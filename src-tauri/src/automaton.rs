//! Automaton Engine: Belph が自分から AI を起こす唯一の場所。人が指示しなくても自走し、確かめるためだけにトークンを使わない。
//!
//! 何をきっかけに何をするかはオートメーションの図（workflow.rs）が決め、このファイルが図をたどって動かす。
//! 部品は汎用: きっかけ（定期・出来事）→ データ（チケットを探す・GitHub の変化）→ 条件 → AI エージェント（プロンプトを実行）・チケットの操作。
//! PR レビュー（レビュー・修正・やり直し）も図のとおりに動く。ここは gate.rs の操作を呼び、レビュー・修正の終わりを出来事として流すだけ。
//! 図に関わらずここで守るもの:
//! - スイッチ: チケット（PR のレビュー・修正を含む）と AI エージェントを動かすのは自動実行のスイッチ。OFF ならきっかけは動かない（チャットの依頼は除く）。
//!   PR レビューだけを止めるのは、図の「PR レビューを回す」を無効にする
//! - AI エージェントはノードごとに1つだけ動かす。動いている間に来た項目はためて、終わったら次の回にまとめて渡す
//! - 実行役の同時実行数・実行中や完了のチケットを AI に渡さないこと
//!
//! 図に出さない仕組み: Claude Desktop の会話の追跡と判定（実行役の結果を読む）。
//! ほかのモジュールは起こし方（orchestrator::start_task / run_agent、desktop の判定役）を持つだけで、時計を持たない

use crate::desktop;
use crate::gate::{self, OpenPr};
use crate::models::{CheckStatus, 
    Executor, IssueRef, IssueStatus, Observation, PrStatus, Task, TaskPatch, TaskStatus, Watch, WatchUntil,
    WatchedState, AutomationRun, RunSource, RunState, RunStep,
};
use crate::orchestrator::{self, clear_error, clip, set_error};
use crate::phases;
use crate::prompts;
use crate::runlog;
use crate::runner;
use crate::sessions;
use crate::state::{Core, SharedCore};
use crate::store::now_rfc3339;
use crate::workflow::{self, Flow, Node, NodeKind, Rule, Workflow};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::Duration;

/// エンジンの時計。定期のノードは、この刻みで自分の間隔が来たかを見る
const TICK: Duration = Duration::from_secs(10);
/// 新着の合図から図に流すまでの間。1つの操作がチケットを何回かに分けて書き込むので、書き終わるのを待つ
const ARRIVAL_SETTLE: Duration = Duration::from_millis(300);
const GH_TIMEOUT: Duration = Duration::from_secs(60);
/// 1回の gh で見る、チケットが持つ Issue の上限（超えた分は次の機会に回さず log に出す）
const MAX_HELD: usize = 50;
/// 1回の gh で見る、ブロックのチケットが待つ PR・Issue の上限
const MAX_WATCHED: usize = 50;

/// 起動時に保存してある状態を画面に出し、エンジンの時計を始める
pub fn spawn(core: SharedCore) {
    match core.store.get_automaton() {
        Ok(st) => core.update_engine(|e| {
            e.last_beat_at = st.last_beat_at;
            e.last_wake_at = st.last_wake_at;
            e.last_wake_reason = st.last_wake_reason;
        }),
        Err(e) => log::warn!("Automaton Engine の状態を読めません: {e:#}"),
    }
    refresh_drive_stats(&core);
    if let Err(e) = core.store.note_all_arrivals() {
        set_error(&core, format!("新着のチケットを読めません: {e:#}"));
    }
    let c = core.clone();
    tokio::spawn(async move {
        let mut tick = interval(TICK);
        let mut clock = Clock::default();
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = c.store.arrived.notified() => tokio::time::sleep(ARRIVAL_SETTLE).await,
            }
            run_tick(&c, &mut clock).await;
        }
    });
    // 図に出さない仕組み: Claude のセッション一覧・Desktop の会話の追跡と判定。gh を待たずに回す
    tokio::spawn(async move {
        let mut tick = interval(TICK);
        loop {
            tick.tick().await;
            if core.env.claude_path.is_none() {
                continue;
            }
            match sessions::poll_once(&core).await {
                Ok(()) => clear_error(&core, "Claude のセッション一覧"),
                Err(e) => {
                    set_error(&core, format!("Claude のセッション一覧を取得できません: {e:#}"));
                    continue;
                }
            }
            match desktop::scan(&core) {
                Ok(idle) => {
                    let grown: Vec<desktop::Idle> = idle.into_iter().filter(|i| core.desktop.would_judge(i.task.id, i.len)).collect();
                    desktop::judge(&core, grown);
                    clear_error(&core, "Claude Desktop の会話");
                }
                Err(e) => set_error(&core, format!("Claude Desktop の会話: {e:#}")),
            }
        }
    });
}

/// 定期のノードが最後に動いた時刻。1分以上の間隔は保存して再起動しても守る（起動のたびに AI を起こさない）
#[derive(Default)]
struct Clock(std::collections::HashMap<String, tokio::time::Instant>);

impl Clock {
    /// 間隔が来たら、今を最後に動いた時刻にして true
    fn due(&mut self, core: &Core, node: &Node) -> Result<bool> {
        let every = node.every_sec();
        if every >= 60.0 {
            let now = chrono::Local::now().fixed_offset();
            let last = core.store.get_automaton()?.fired.get(&node.id).cloned();
            if !minutes_passed(last.as_deref(), now, (every / 60.0).round() as i64) {
                return Ok(false);
            }
            core.store.update_automaton(|st| {
                st.fired.insert(node.id.clone(), now.to_rfc3339());
            })?;
            return Ok(true);
        }
        let now = tokio::time::Instant::now();
        let due = self.0.get(&node.id).is_none_or(|at| now.duration_since(*at).as_secs_f64() >= every);
        if due {
            self.0.insert(node.id.clone(), now);
        }
        Ok(due)
    }
}

/// きっかけのノードの結果をステータスバーのエラーに出す（ノードの名前で出し、うまくいったら消す）
fn report(core: &Core, name: &str, r: Result<()>) {
    match r {
        Ok(()) => clear_error(core, name),
        Err(e) => set_error(core, format!("{name}: {e:#}")),
    }
}

/// 10秒ごとと、チケットが新着になった時: 間隔が来た定期のノードと、PR のレビュー・修正が終わった・チケットが新着になった出来事を流し、AI エージェントにたまった項目を渡し、順番待ちのチケットを実行役に動かす
async fn run_tick(core: &SharedCore, clock: &mut Clock) {
    runner::expire_rate_limit(core, chrono::Utc::now().timestamp());
    let (wf, sw) = match engine_workflow(core).and_then(|wf| Ok((wf, Sw::read(core)?))) {
        Ok(v) => v,
        Err(e) => return set_error(core, format!("オートメーションの図: {e:#}")),
    };
    // 利用者が時刻を指定した1回の再開は、全体の自動実行をオンにしなくても動く。
    report(core, "再開予約", crate::store::resume_once::tick(core, &wf));
    if sw.agent {
        for node in wf.nodes.iter().filter(|n| n.enabled && n.kind == NodeKind::Schedule) {
            let r = match clock.due(core, node) {
                Ok(true) => fire_tick(core, &wf, node).await,
                Ok(false) => continue,
                Err(e) => Err(e),
            };
            report(core, &node.name(), r);
        }
    }
    if sw.agent {
        report(core, "PR レビュー", pr_events(core, &wf, sw).await);
        // 図の中で作ったレビュー・修正のチケットは上の線で順番待ちに入るので、その後に見る
        report(core, "新着のチケット", arrivals(core, &wf, sw).await);
    }
    match flush_agents(core, &wf, sw, None).await {
        Ok(_) => clear_error(core, "AI エージェント"),
        Err(e) => set_error(core, format!("AI エージェント: {e:#}")),
    }
    // PR を出したチケットが後から分かったレビューを、そのチケットの段階にそろえる
    if sw.agent {
        report(core, "PR レビューの項目", known_prs(core).and_then(|known| known.map_or(Ok(()), |k| gate::reconcile_reviews(core, &k).map(drop))));
    }
    // 別の確認役の段階で待っているチケットのうち、レビューが通ったものを次の段階へ進める（順番待ちに入れるので、実行役を動かす前に）
    report(core, "レビュー待ち", gate::advance_reviewed(core).map(drop));
    // 判断を終えた AI エージェントが見たチケットを、その出口から流す（計画役が段階を決めたチケットは、ここから着手へ）
    report(core, "AI エージェントの出口", agents_done(core, &wf, sw).await);
    report(core, "実行役", flush_workers(core, &wf, sw).await.map(drop));
}

/// 新しい会話で判断させた AI エージェントが終わっていたら、渡してあったチケットを、今の中身で出口「判断を終えたチケット」から流す（1回だけ）。
/// エージェントが何を決めたかはチケットの中身に出る（踏む段階が決まった・状態が変わった）ので、後ろの条件で分けられる
pub(crate) async fn agents_done(core: &SharedCore, wf: &Workflow, sw: Sw) -> Result<()> {
    let ended: Vec<String> = core.agent_given.lock().unwrap().keys().filter(|id| !core.runs.is_agent_running(id)).cloned().collect();
    if ended.is_empty() {
        return Ok(());
    }
    let watched = core.store.get_automaton()?.watched;
    let mut w = Walk::new(core, wf, sw);
    let mut r = Ok(());
    for id in ended {
        let given = core.agent_given.lock().unwrap().remove(&id).unwrap_or_default();
        let Some(node) = wf.nodes.iter().find(|n| n.id == id && n.enabled) else { continue };
        let queued: Vec<i64> = core.store.queued_work()?.iter().map(|w| w.task_id).collect();
        let mut items = Vec::new();
        let mut undecided = Vec::new();
        for task in given {
            let Some(t) = core.store.get_task(task)? else { continue };
            let item = task_item(core, &t, "", &watched)?;
            if is_planner(node) {
                // 段階が決まったチケットは、新着になった出来事からもう着手へ進んでいることが多い。二重に流さない
                if t.status != TaskStatus::Todo || core.runs.is_task_running(t.id) {
                    continue;
                }
                if t.plan.is_none() {
                    // 指示の予約があっても、段階が決まらずに終わったことは本人へ伝える。
                    // 終了を拾う前に返事が来た場合は、その返事を前の判断結果で上書きしない。
                    if !sw.agent || core.store.has_pending_approval(t.id)? || core.store.count_events_since_progress(t.id, PLAN_ASKED, "")? == 0 {
                        core.store.put_back_arrivals([t.id]);
                        continue;
                    }
                    ask_human_after_planner(core, node, &t)?;
                    undecided.push(item);
                    continue;
                }
                if queued.contains(&t.id) { continue; }
            }
            items.push(item);
        }
        if !items.is_empty() || !undecided.is_empty() {
            w.enter(node, None, "", &[undecided.as_slice(), items.as_slice()].concat());
            match undecided.len() {
                0 => w.note(node, "判断を終えた", false),
                n => w.note(node, format!("{n}件は段階が決まらず、人に回した"), true),
            }
        }
        if let Err(e) = w.follow(node, "done", Batch { flow: Flow::Tasks, items }).await {
            r = Err(e);
            break;
        }
    }
    w.finish();
    r.map(drop)
}

fn interval(every: Duration) -> tokio::time::Interval {
    let mut i = tokio::time::interval(every);
    i.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    i
}


// ---- PR レビュー ----

/// PR レビューのチケット（レビュー・修正）
pub(crate) fn is_review_task(t: &Task) -> bool {
    t.source == gate::SOURCE_GATE || t.source == gate::SOURCE_FIX
}

/// GitHub の変化のノードが最後に見た自分の open PR（URL ごと）。まだ一度も見ていなければ None
fn known_prs(core: &Core) -> Result<Option<BTreeMap<String, OpenPr>>> {
    let st = core.store.get_automaton()?;
    if st.baselines.is_empty() {
        return Ok(None);
    }
    Ok(Some(st.baselines.values().flat_map(open_prs).map(|p| (p.url.clone(), p)).collect()))
}

/// 修正のチケットが終わった・レビューのチケットが結論を出して終わったことを、出来事として図に流す（1回ずつ）。
/// 修正を先に流す（修正の後のレビューのやり直しで、古い結論を流さない）。修正の流れで GitHub を見られなくても、レビューの結論は流す
pub(crate) async fn pr_events(core: &SharedCore, wf: &Workflow, sw: Sw) -> Result<()> {
    let fixes = gate::finished_fixes(core)?;
    let r = fire_task_event(core, wf, sw, "fix_done", &fixes).await;
    let open = known_prs(core)?.map(|m| m.into_iter().map(|(url, p)| (url, p.head_sha)).collect());
    let reviews = gate::finished_reviews(core, open.as_ref())?;
    fire_task_event(core, wf, sw, "review_done", &reviews).await?;
    r
}

/// 新着になったチケットを、出来事として図に流す。自動実行が OFF の間は呼ばれず、たまった分は ON にした時に流れる
async fn arrivals(core: &SharedCore, wf: &Workflow, sw: Sw) -> Result<()> {
    let ids = core.store.take_arrivals();
    if ids.is_empty() {
        return Ok(());
    }
    let r = async {
        let queued = core.store.queued_work()?;
        let mut list = Vec::new();
        for id in &ids {
            let Some(t) = core.store.get_task(*id)? else { continue };
            // 推進役の初回指示は計画の代わりにはならない。旧版の push で止まった新着も拾う。
            if t.status != TaskStatus::Todo || queued.iter().any(|w| w.task_id == *id &&
                !(is_push(&w.worker) && t.plan.is_none() && !is_review_task(&t))) {
                continue;
            }
            if core.runs.is_task_running(*id) || core.store.has_pending_approval(*id)? {
                core.store.put_back_arrivals([*id]);
                continue;
            }
            list.push((*id, Map::new()));
        }
        fire_task_event(core, wf, sw, "arrived", &list).await
    }
    .await;
    if r.is_err() {
        core.store.put_back_arrivals(ids);
    }
    r
}

/// チケットの出来事を、出来事にだけある値を足して流す
async fn fire_task_event(core: &SharedCore, wf: &Workflow, sw: Sw, event: &str, list: &[(i64, Map<String, Value>)]) -> Result<()> {
    if list.is_empty() {
        return Ok(());
    }
    let watched = core.store.get_automaton()?.watched;
    let mut w = Walk::new(core, wf, sw);
    let mut r = Ok(());
    for node in wf.events(event) {
        let mut items = Vec::new();
        for (id, extra) in list {
            let Some(t) = core.store.get_task(*id)? else { continue };
            let mut item = task_item(core, &t, &node.text("note"), &watched)?;
            item.fields.extend(extra.clone());
            items.push(item);
        }
        if let Err(e) = w.fire(node, Batch { flow: Flow::Tasks, items }).await {
            r = Err(e);
            break;
        }
    }
    w.finish();
    r
}

/// 前の時刻から minutes 分たったか。記録が無い・読めない時も true
pub fn minutes_passed(last: Option<&str>, now: chrono::DateTime<chrono::FixedOffset>, minutes: i64) -> bool {
    match last.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()) {
        Some(at) => now - at >= chrono::Duration::minutes(minutes),
        None => true,
    }
}

/// CI の結果がまだ無い（実行中・登録前）
fn checks_pending(s: &str) -> bool {
    matches!(s, "PENDING" | "EXPECTED" | "")
}

/// マージ可否を GitHub が計算中
fn mergeable_pending(s: &str) -> bool {
    s == "UNKNOWN"
}

/// 比べる前に、結果待ちの値（CI の実行中・mergeable の計算中）を前回の結果で置き換える。
/// 結果待ちに入った時に伝えず、元の結果に戻った時にも伝えない（自分の push・base の更新のたびに AI を起こさない）
pub fn settle(before: &Observation, mut now: Observation) -> Observation {
    for (url, a) in now.prs.iter_mut() {
        let Some(b) = before.prs.get(url) else { continue };
        if checks_pending(&a.checks) && !checks_pending(&b.checks) {
            a.checks = b.checks.clone();
        }
        if mergeable_pending(&a.mergeable) && !mergeable_pending(&b.mergeable) {
            a.mergeable = b.mergeable.clone();
        }
    }
    now
}

/// ハートビートが比べる変化（AI に伝える1行ずつ）。after は settle 済みのもの。
/// 自分の PR の push（head が変わった・PR を出した）は pr_new_head として伝える（既定の図はレビューにだけ回す）。
/// 自分のしたことのうち draft の切り替え・自分のコメントは伝えない。
/// 結果待ちからの変化は、失敗（CI の FAILURE / ERROR・コンフリクト）だけ伝える（新しい PR の CI が通っただけでは起こさない）
#[cfg(test)]
pub fn diff(before: &Observation, after: &Observation) -> Vec<String> {
    diff_with(before, after, &DiffFilter::ALL).into_iter().map(|c| c.text).collect()
}

/// GitHub の変化1件
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// 変化の種類（workflow::CHANGE_KINDS）
    pub kind: &'static str,
    /// 変化した PR・Issue（割り当て数の増減のように1件に決まらない時は空）
    pub url: String,
    /// AI に伝える1行
    pub text: String,
}

fn change(kind: &'static str, url: &str, text: String) -> Change {
    Change { kind, url: url.to_string(), text }
}

/// ハートビートが変化として伝えるもの（ハートビートのノードの設定）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiffFilter {
    pub pr_head: bool,
    pub pr_review: bool,
    pub pr_ci: bool,
    pub pr_mergeable: bool,
    pub pr_comments: bool,
    pub pr_closed: bool,
    pub assigned: bool,
    pub issue_state: bool,
    pub issue_comments: bool,
}

impl DiffFilter {
    #[cfg(test)]
    pub const ALL: DiffFilter = DiffFilter {
        pr_head: true,
        pr_review: true,
        pr_ci: true,
        pr_mergeable: true,
        pr_comments: true,
        pr_closed: true,
        assigned: true,
        issue_state: true,
        issue_comments: true,
    };

    fn of(node: &Node) -> DiffFilter {
        DiffFilter {
            pr_head: node.flag("pr_head"),
            pr_review: node.flag("pr_review"),
            pr_ci: node.flag("pr_ci"),
            pr_mergeable: node.flag("pr_mergeable"),
            pr_comments: node.flag("pr_comments"),
            pr_closed: node.flag("pr_closed"),
            assigned: node.flag("assigned"),
            issue_state: node.flag("issue_state"),
            issue_comments: node.flag("issue_comments"),
        }
    }
}

/// 自分の PR に新しい push があった（PR を出した時を含む）
fn new_head(url: &str, p: &PrStatus, opened: bool) -> Change {
    let short = &p.head_sha[..p.head_sha.len().min(7)];
    let what = if opened { "が出た" } else { "に新しい push" };
    change("pr_new_head", url, format!("PR {}#{}「{}」 {what}（head {short}）", p.repo, p.number, p.title))
}

pub fn diff_with(before: &Observation, after: &Observation, f: &DiffFilter) -> Vec<Change> {
    let mut out = Vec::new();
    let or_none = |s: &str| if s.is_empty() { "なし".to_string() } else { s.to_string() };
    for (url, a) in after.prs.iter().filter(|_| f.pr_head) {
        match before.prs.get(url) {
            None => out.push(new_head(url, a, true)),
            Some(b) if b.head_sha != a.head_sha => out.push(new_head(url, a, false)),
            Some(_) => {}
        }
    }
    for (url, b) in &before.prs {
        let label = format!("PR {}#{}「{}」", b.repo, b.number, b.title);
        let Some(a) = after.prs.get(url) else {
            if f.pr_closed {
                out.push(change("pr_closed", url, format!("{label} がマージかクローズされた（{url}）")));
            }
            continue;
        };
        if f.pr_review && a.review != b.review {
            let kind = match a.review.as_str() {
                "CHANGES_REQUESTED" => "changes_requested",
                "APPROVED" => "approved",
                _ => "review_other",
            };
            out.push(change(kind, url, format!("{label} のレビュー: {} → {}", or_none(&b.review), or_none(&a.review))));
        }
        let ci_failed = matches!(a.checks.as_str(), "FAILURE" | "ERROR");
        if f.pr_ci && a.checks != b.checks && !checks_pending(&a.checks) && (!checks_pending(&b.checks) || ci_failed) {
            let kind = if ci_failed { "ci_failed" } else { "ci_passed" };
            out.push(change(kind, url, format!("{label} の CI: {} → {}", or_none(&b.checks), or_none(&a.checks))));
        }
        let conflicted = a.mergeable == "CONFLICTING";
        if f.pr_mergeable && a.mergeable != b.mergeable && !mergeable_pending(&a.mergeable) && (!mergeable_pending(&b.mergeable) || conflicted) {
            let kind = if conflicted { "conflict" } else { "mergeable" };
            out.push(change(kind, url, format!("{label} のマージ可否: {} → {}", or_none(&b.mergeable), or_none(&a.mergeable))));
        }
        if f.pr_comments && a.others_at > b.others_at {
            out.push(change("pr_comment", url, format!("{label} に自分以外から新しいコメント・レビュー（{url}）")));
        }
    }
    for (url, a) in after.assigned.iter().filter(|_| f.assigned) {
        if !before.assigned.contains_key(url) {
            out.push(change("assigned", url, format!("新しくアサインされた Issue {}「{}」（{url}）", a.label, a.title)));
        }
    }
    for (url, b) in before.assigned.iter().filter(|_| f.assigned) {
        if !after.assigned.contains_key(url) {
            out.push(change("unassigned", url, format!("アサインが外れたかクローズされた Issue {}「{}」（{url}）", b.label, b.title)));
        }
    }
    let listed_same = before.assigned.keys().eq(after.assigned.keys());
    if f.assigned && listed_same && before.assigned_count != after.assigned_count {
        out.push(change("assigned", "", format!("アサインされた open Issue の数: {} → {}", before.assigned_count, after.assigned_count)));
    }
    // チケットが持つ Issue は、前回も見ていたものだけ比べる（チケットができた・閉じたことは変化ではない）
    for (url, a) in &after.held {
        let Some(b) = before.held.get(url) else { continue };
        let label = format!("チケット #{} の Issue {}", a.task_id, a.label);
        if f.issue_state && a.state != b.state {
            out.push(change("issue_state", url, format!("{label} が {} → {}（{url}）", b.state, a.state)));
        }
        if f.issue_comments && a.others_at > b.others_at {
            out.push(change("issue_comment", url, format!("{label} に自分以外から新しいコメント（{url}）")));
        }
    }
    out
}

/// 変化した PR・Issue を扱うチケット（未完了で、出どころか待つ先がその URL。PR レビューのチケットは除く）
fn task_for(tasks: &[Task], watches: &[(i64, Watch)], url: &str) -> Option<i64> {
    if url.is_empty() {
        return None;
    }
    let open = |t: &&Task| !t.status.is_closed() && !is_review_task(t);
    tasks
        .iter()
        .filter(open)
        .find(|t| t.source_url.as_deref() == Some(url))
        .or_else(|| tasks.iter().filter(open).find(|t| watches.iter().any(|(id, w)| *id == t.id && w.url == url)))
        .map(|t| t.id)
}

pub(crate) fn open_prs(obs: &Observation) -> Vec<OpenPr> {
    obs.prs
        .iter()
        .map(|(url, p)| OpenPr {
            url: url.clone(),
            title: p.title.clone(),
            number: p.number,
            repo: p.repo.clone(),
            name: p.name.clone(),
            head_sha: p.head_sha.clone(),
        })
        .collect()
}

/// チケットが持つ Issue（未完了のチケットの source_url が GitHub の Issue）
#[derive(Debug, Clone, PartialEq)]
pub struct HeldIssue {
    pub url: String,
    pub owner: String,
    pub name: String,
    pub number: i64,
    pub task_id: i64,
}

/// owner・リポジトリ名に使える文字だけか（gh に渡す値を GitHub の名前の形に限る）
fn is_repo_part(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('-') && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// https://github.com/<owner>/<name>/issues/<n> を読む。それ以外の形は None
pub fn parse_issue_url(url: &str) -> Option<(String, String, i64)> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let (owner, name, kind, n) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let n = n.split(['#', '?']).next()?;
    if kind != "issues" || !is_repo_part(owner) || !is_repo_part(name) || n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // GraphQL の Int は32ビット。収まらない番号を渡すと問い合わせ全体が失敗する
    let n: i32 = n.parse().ok()?;
    (n > 0).then(|| (owner.to_string(), name.to_string(), i64::from(n)))
}

fn held_issues(open_tasks: &[Task]) -> Vec<HeldIssue> {
    let mut seen = std::collections::HashSet::new();
    let mut held: Vec<HeldIssue> = open_tasks
        .iter()
        .filter(|t| !t.status.is_closed())
        .filter_map(|t| {
            let url = t.source_url.as_deref()?;
            let (owner, name, number) = parse_issue_url(url)?;
            let url = format!("https://github.com/{owner}/{name}/issues/{number}");
            seen.insert(url.clone()).then_some(HeldIssue { url, owner, name, number, task_id: t.id })
        })
        .collect();
    if held.len() > MAX_HELD {
        log::warn!("ハートビート: チケットが持つ Issue {} 件のうち、先頭 {MAX_HELD} 件だけ見ます", held.len());
        held.truncate(MAX_HELD);
    }
    held
}

/// 自分以外の最新の書き込みを見るのに使う、直近の件数
const RECENT: usize = 20;

const PR_FIELDS: &str = "url title number headRefOid reviewDecision mergeable \
repository { name nameWithOwner } comments(last: 20) { nodes { createdAt author { login } } } \
reviews(last: 20) { nodes { createdAt author { login } } } \
commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }";

fn watch_fields(watched: &[String]) -> String {
    (0..watched.len())
        .map(|i| {
            format!(
                " w{i}: resource(url: $w{i}) {{ ... on PullRequest {{ state commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ state }} }} }} }} }} ... on Issue {{ state }} }}"
            )
        })
        .collect()
}

fn watch_args(watched: &[String]) -> Vec<String> {
    let vars = (0..watched.len()).map(|i| format!("$w{i}: URI!")).collect::<Vec<_>>().join(", ");
    let mut args = vec!["api".into(), "graphql".into(), "-f".into(), format!("query=query({vars}) {{ {} }}", watch_fields(watched))];
    for (i, url) in watched.iter().enumerate() {
        args.extend(["-f".into(), format!("w{i}={url}")]);
    }
    args
}

/// 1回の gh api graphql で全部見る問い合わせ。チケットが持つ Issue は変数（o{i}・n{i}・i{i}）、見張る PR・Issue は URL（w{i}）で渡す
fn query(held: &[HeldIssue], watched: &[String]) -> String {
    let mut vars: String = (0..held.len()).map(|i| format!(", $o{i}: String!, $n{i}: String!, $i{i}: Int!")).collect();
    vars.extend((0..watched.len()).map(|i| format!(", $w{i}: URI!")));
    let watches = watch_fields(watched);
    let issues: String = (0..held.len())
        .map(|i| {
            format!(
                " h{i}: repository(owner: $o{i}, name: $n{i}) {{ issue(number: $i{i}) {{ state comments(last: {RECENT}) {{ nodes {{ createdAt author {{ login }} }} }} }} }}"
            )
        })
        .collect();
    format!(
        "query($prs: String!, $assigned: String!{vars}) {{ viewer {{ login }} \
prs: search(query: $prs, type: ISSUE, first: 100) {{ nodes {{ ... on PullRequest {{ {PR_FIELDS} }} }} }} \
assigned: search(query: $assigned, type: ISSUE, first: 100) {{ issueCount nodes {{ ... on Issue {{ url title number repository {{ nameWithOwner }} }} }} }}\
{issues}{watches} }}"
    )
}

/// gh に渡す引数（シェルを通さない）。文字列の変数は -f（@ で始まってもファイルとして読まない）、数は -F
fn gh_args(held: &[HeldIssue], watched: &[String]) -> Vec<String> {
    let mut args: Vec<String> = vec!["api".into(), "graphql".into(), "-f".into(), format!("query={}", query(held, watched))];
    args.extend(["-f".into(), "prs=is:pr is:open author:@me archived:false".into()]);
    args.extend(["-f".into(), "assigned=is:issue is:open assignee:@me archived:false".into()]);
    for (i, h) in held.iter().enumerate() {
        args.extend(["-f".into(), format!("o{i}={}", h.owner), "-f".into(), format!("n{i}={}", h.name)]);
        args.extend(["-F".into(), format!("i{i}={}", h.number)]);
    }
    for (i, url) in watched.iter().enumerate() {
        args.extend(["-f".into(), format!("w{i}={url}")]);
    }
    args
}

pub(crate) async fn fetch(core: &Core, held: &[HeldIssue], watched: &[String]) -> Result<Observation> {
    parse_observation(&gh_output(core, gh_args(held, watched)).await?, held, watched)
}

async fn gh_output(core: &Core, args: Vec<String>) -> Result<String> {
    let mut cmd = tokio::process::Command::new(core.env.program("gh"));
    cmd.args(args)
        .env("PATH", &core.env.path_var)
        .current_dir(&core.env.home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::env::Quiet::quiet(&mut cmd);
    let out = tokio::time::timeout(GH_TIMEOUT, cmd.output())
        .await
        .map_err(|_| anyhow!("gh が {} 秒以内に終わりませんでした", GH_TIMEOUT.as_secs()))?
        .context("gh を起動できません（GitHub CLI をインストールして gh auth login してください）")?;
    // チケットが持つ Issue が消えていると gh は失敗で終わるが、出力には残りの結果がある
    let stdout = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() && !stdout.trim_start().starts_with('{') {
        bail!("gh が失敗しました: {}", clip(String::from_utf8_lossy(&out.stderr).trim(), 200));
    }
    Ok(stdout.into_owned())
}

/// gh api graphql の出力を読む。チケットが持つ Issue が見つからない（NOT_FOUND）のは NOT_FOUND として読み、ほかのエラーは失敗にする
pub fn parse_observation(json: &str, held: &[HeldIssue], watched: &[String]) -> Result<Observation> {
    read_observation(json, held, watched, false)
}

fn read_observation(json: &str, held: &[HeldIssue], watched: &[String], targets_only: bool) -> Result<Observation> {
    let v: Value = serde_json::from_str(json).context("gh の出力を読めません")?;
    // チケットが持つ Issue（h{i}）のエラーはその Issue だけ見ない（権限が無い org など。PR の様子まで見られなくしない）。
    // 見つからない（NOT_FOUND）のは NOT_FOUND として残す。ほかのエラーは失敗にする
    let mut unreadable = std::collections::HashSet::new();
    let mut unavailable = std::collections::HashMap::new();
    for e in v.get("errors").and_then(Value::as_array).into_iter().flatten() {
        let alias = e["path"][0].as_str().unwrap_or("");
        let numbered = |p: char| alias.strip_prefix(p).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        // 監視対象そのものに付いたエラーだけを記録する。CI 等の部分失敗は判定しない。
        if numbered('w') {
            if e["path"].as_array().is_some_and(|p| p.len()==1)
                && let Some(kind @ ("NOT_FOUND" | "FORBIDDEN")) = e["type"].as_str() {
                unavailable.insert(alias.to_string(),kind);
                continue;
            }
            log::warn!("ハートビート: 見張る PR・Issue を見られません（{alias}）: {}", clip(&e.to_string(), 200));
            unreadable.insert(alias.to_string());
            continue;
        }
        let is_held = numbered('h');
        if !is_held {
            bail!("GitHub がエラーを返しました: {}", clip(&e.to_string(), 200));
        }
        if e.get("type").and_then(Value::as_str) != Some("NOT_FOUND") {
            log::warn!("ハートビート: チケットの Issue を見られません（{alias}）: {}", clip(&e.to_string(), 200));
            unreadable.insert(alias.to_string());
        }
    }
    let data = v.get("data").filter(|d| d.is_object()).ok_or_else(|| anyhow!("gh の出力に data がありません"))?;
    let text = |n: &Value, k: &str| n.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let me = data["viewer"]["login"].as_str().unwrap_or("");
    // 自分以外が書いた最新の時刻（RFC3339 の UTC なので文字列で比べられる）
    let others_at = |n: &Value, lists: &[&str]| -> String {
        lists
            .iter()
            .flat_map(|k| n[*k]["nodes"].as_array().into_iter().flatten())
            .filter(|c| c["author"]["login"].as_str().is_some_and(|l| l != me))
            .filter_map(|c| c["createdAt"].as_str())
            .max()
            .unwrap_or("")
            .to_string()
    };
    let mut obs = Observation::default();
    for (i, url) in watched.iter().enumerate() {
        let alias = format!("w{i}");
        if unreadable.contains(&alias) {
            continue;
        }
        let Some(node) = data.get(&alias) else { continue };
        let state = if let Some(kind) = unavailable.get(&alias) {
            *kind
        } else if node.is_null() {
            "NOT_FOUND"
        } else if let Some(state @ ("OPEN" | "CLOSED" | "MERGED")) = node["state"].as_str() {
            state
        } else {
            continue;
        };
        let checks = node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str().unwrap_or("").to_string();
        obs.watched.insert(url.clone(), WatchedState { state:state.into(), checks, ..Default::default() });
    }
    if targets_only {
        return Ok(obs);
    }
    let prs = data["prs"]["nodes"].as_array().ok_or_else(|| anyhow!("gh の出力に PR の一覧がありません"))?;
    for n in prs {
        let (url, head_sha) = (text(n, "url"), text(n, "headRefOid"));
        let Some(number) = n.get("number").and_then(Value::as_i64) else { continue };
        if url.is_empty() || head_sha.is_empty() {
            continue;
        }
        let checks = n["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str().unwrap_or("").to_string();
        obs.prs.insert(
            url,
            PrStatus {
                title: text(n, "title"),
                number,
                repo: text(&n["repository"], "nameWithOwner"),
                name: text(&n["repository"], "name"),
                head_sha,
                review: text(n, "reviewDecision"),
                checks,
                mergeable: text(n, "mergeable"),
                others_at: others_at(n, &["comments", "reviews"]),
            },
        );
    }
    let assigned = &data["assigned"];
    let nodes = assigned["nodes"].as_array().ok_or_else(|| anyhow!("gh の出力にアサインされた Issue の一覧がありません"))?;
    for n in nodes {
        let url = text(n, "url");
        let Some(number) = n.get("number").and_then(Value::as_i64) else { continue };
        if url.is_empty() {
            continue;
        }
        let label = format!("{}#{number}", text(&n["repository"], "nameWithOwner"));
        obs.assigned.insert(url, IssueRef { label, title: text(n, "title") });
    }
    obs.assigned_count = assigned["issueCount"].as_i64().unwrap_or(obs.assigned.len() as i64);
    let held_map: BTreeMap<String, IssueStatus> = held
        .iter()
        .enumerate()
        .filter(|(i, _)| !unreadable.contains(&format!("h{i}")))
        .map(|(i, h)| {
            let issue = &data[format!("h{i}").as_str()]["issue"];
            let state = issue.get("state").and_then(Value::as_str).unwrap_or("NOT_FOUND").to_string();
            let status = IssueStatus {
                label: format!("{}/{}#{}", h.owner, h.name, h.number),
                task_id: h.task_id,
                state,
                others_at: others_at(issue, &["comments"]),
            };
            (h.url.clone(), status)
        })
        .collect();
    obs.held = held_map;
    Ok(obs)
}

// ---- 推進 ----

/// https://github.com/<owner>/<name>/(pull|issues)/<n> を、見張る URL の形に揃える。それ以外の形は None
pub fn normalize_watch_url(url: &str) -> Option<String> {
    let rest = url.trim().strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let (owner, name, kind, n) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let n = n.split(['#', '?']).next()?;
    if !matches!(kind, "pull" | "issues") || !is_repo_part(owner) || !is_repo_part(name) || n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: i32 = n.parse().ok().filter(|n| *n > 0)?;
    Some(format!("https://github.com/{owner}/{name}/{kind}/{n}"))
}

fn remember_watches(
    st: &mut crate::models::AutomatonState,
    active: &std::collections::BTreeSet<String>,
    mut watched: BTreeMap<String, WatchedState>,
    now: &str,
) {
    watched.retain(|url,_| active.contains(url));
    st.watch_history.retain(|url, _| active.contains(url));
    for (url, sample) in &mut watched {
        sample.unavailable_count = if sample.unavailable() {
            sample.checks.clear();
            st.watch_history.get(url).map_or(1,|prev| prev.unavailable_count.saturating_add(1))
        } else { 0 };
        st.watch_history.insert(url.clone(), crate::models::WatchSample {
            at: now.into(), state: sample.state.clone(), checks: sample.checks.clone(),
            unavailable_count: sample.unavailable_count,
            needs_review: sample.unavailable_count >= crate::models::WATCH_UNAVAILABLE_LIMIT,
        });
    }
    st.watched = watched;
}

/// 1 回の取得上限を超える場合は前回の続きから。失敗したバッチだけで後続を塞がない。
fn watched_urls(core: &Core, watches: &[(i64, Watch)]) -> Result<Vec<String>> {
    let mut urls: Vec<String> = watches.iter().map(|(_, w)| w.url.clone()).collect();
    urls.sort();
    urls.dedup();
    if !urls.is_empty() || {
        let st = core.store.get_automaton()?;
        !st.watched.is_empty() || !st.watch_history.is_empty()
    } {
        core.store.update_automaton(|st| {
            // 取得に失敗しても前回の結果を新しい判断に使わない。画面用の watch_history は残す。
            st.watched.clear();
            st.watch_history.retain(|url,_| urls.binary_search(url).is_ok());
            if urls.len() <= MAX_WATCHED {
                return;
            }
            if let Some(last) = &st.watch_cursor {
                let start = urls.partition_point(|url| url <= last);
                urls.rotate_left(start);
            }
            urls.truncate(MAX_WATCHED);
            st.watch_cursor = urls.last().cloned();
        })?;
    }
    Ok(urls)
}

/// 5時間枠の使用率が ceiling（0-1）以上（枠を使い切って全部がエラーになるのを避ける）
fn rate_limited(core: &Core, ceiling: f64) -> bool {
    core.engine.lock().unwrap().rate_limit_utilization.is_some_and(|u| u >= ceiling)
}

// ---- オートメーションの図をたどる ----

/// 保存した図（無ければ既定の図）。画面に出す・保存する、階層のままの図
pub fn current_workflow(core: &Core) -> Result<Workflow> {
    Ok(core.store.get_workflow()?.unwrap_or_else(workflow::default_workflow))
}

/// エンジンがたどる図: 保存した図のファンクションを平らに展開したもの（働く部品と、それをつなぐ線だけ）
pub fn engine_workflow(core: &Core) -> Result<Workflow> {
    current_workflow(core)?.flatten()
}

/// エンジンが図に関わらず守るスイッチ
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sw {
    /// 自動実行（チケットと AI エージェント）
    agent: bool,
    /// 実行を判定した時点の設定をログにも使う。
    autopilot: bool,
}

impl Sw {
    fn read(core: &Core) -> Result<Sw> {
        let s = core.store.get_settings()?;
        Ok(Sw { agent: s.autopilot && s.onboarding_done, autopilot: s.autopilot })
    }
}

/// 線を流れる項目1つ
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// きっかけの一言（AI エージェントの {{notes}}、チケットなら渡した理由）
    note: String,
    /// チケットの項目ならチケットの id
    task: Option<i64>,
    /// 中身（条件で使う。チケットは task_fields、変化は text）
    fields: Map<String, Value>,
    /// 実行役の利用制限について同じ実行で確認できた解除時刻。
    window_reset: Option<chrono::DateTime<chrono::Utc>>,
    /// チャットの依頼から来た（自動実行が OFF でも AI に渡す）
    manual: bool,
}

#[derive(Debug, Clone)]
struct Batch {
    flow: Flow,
    items: Vec<Item>,
}

impl Batch {
    fn tick(note: String, manual: bool) -> Batch {
        Batch { flow: Flow::Tick, items: vec![Item { note, task: None, fields: Map::new(), window_reset:None, manual }] }
    }

    fn note(&self) -> String {
        self.items.iter().map(|i| i.note.as_str()).find(|n| !n.is_empty()).unwrap_or_default().to_string()
    }
}

fn automation_paused(t: &Task) -> bool {
    orchestrator::interrupted_limited_run(t)
        || t.blocker.as_deref().is_some_and(|b| b.ends_with(orchestrator::STOPPED_BLOCKER_SUFFIX))
}

/// チケットの中身（条件で選べる項目。workflow::item_fields と対応）
fn task_fields(core: &Core, t: &Task, watched: &BTreeMap<String, WatchedState>) -> Result<Map<String, Value>> {
    let now = chrono::Local::now().fixed_offset();
    let since = |kind: &str| core.store.count_events_since_progress(t.id, kind, "");
    let watch = if t.status == TaskStatus::Blocked { core.store.get_watch(t.id)? } else { None };
    let observed = watch.as_ref().and_then(|w| watched.get(&w.url).map(|s| (w, s)));
    let met = observed.is_some_and(|(w, s)| s.satisfies(w.until));
    let setback = observed.and_then(|(w, s)| s.setback(w.until));
    let reason = setback.zip(observed).map(|(why, (w,s))| {
        if s.unavailable() {
            format!("{} で{}。{}の成否は不明です。既存の権限内で URL と監視条件を確認し、移転先や代替の確認方法を検討してください。削除や完了を推定せず、権限変更が必要なら本人に相談してください",w.url,why,w.until.label())
        } else {
            format!("{} で{}。{}の条件は未達です。最新の状態と原因を確認し、同じ待ち条件に戻す前に次の手を判断してください", w.url, why, w.until.label())
        }
    });
    let idle = chrono::DateTime::parse_from_rfc3339(&t.updated_at).map(|at| (now - at).num_minutes()).unwrap_or(i64::MAX);
    let queued = core.store.is_queued(t.id)?;
    // 別の確認役の段階でレビューを待つチケットは、PR が閉じても「待っていたことが起きた」にしない（gate::advance_reviewed が次の段階へ進める）
    let review_wait = t.status == TaskStatus::Blocked && t.blocker.as_deref().is_some_and(|b| b.starts_with(gate::REVIEW_WAIT_PREFIX));
    let reviewing = setback.is_some() && core.agent_given.lock().unwrap().values().any(|ids| ids.contains(&t.id));
    let v = json!({
        "status": t.status.as_str(),
        "executor": t.executor.as_str(),
        "phase": t.phase.map_or("none", |p| p.as_str()),
        "title": t.title,
        "running": core.runs.is_task_running(t.id),
        "ai_waiting": t.status == TaskStatus::Todo && t.executor == Executor::Background,
        "pr_review": is_review_task(t),
        "paused": automation_paused(t),
        "planned": t.plan.is_some(),
        "watching": review_wait || reviewing || (watch.is_some() && !met && setback.is_none()),
        "watch_reviews": if setback.is_some() { since("watch_review")? } else { 0 },
        "watch_failed": setback.is_some() && !review_wait,
        "watch_reason": reason,
        "watch_setback": setback,
        "watch_met": met && !review_wait,
        "waiting_for": watch.as_ref().map_or(String::new(), |w| format!("{} が{}", w.url, w.until.label())),
        "handed_off": since("handoff")? > 0,
        "given_to_ai": since("drive")? > 0,
        "pushes": since("push")?,
        "retries": since("retry")?,
        "idle_min": idle,
        "queued": queued,
    });
    Ok(match v {
        Value::Object(m) => m,
        _ => Map::new(),
    })
}

fn task_item(core: &Core, t: &Task, note: &str, watched: &BTreeMap<String, WatchedState>) -> Result<Item> {
    let fields = task_fields(core, t, watched)?;
    let note = if t.status == TaskStatus::Blocked && fields["watch_failed"] == true { fields["watch_reason"].as_str().unwrap_or(note) } else { note };
    Ok(Item { note: note.to_string(), task: Some(t.id), fields, window_reset:None, manual: false })
}

/// どの項目でも使える全体の値
fn global_fields(core: &Core) -> Result<Map<String, Value>> {
    let rate = core.engine.lock().unwrap().rate_limit_utilization.unwrap_or(0.0) * 100.0;
    let free = (core.store.get_settings()?.max_parallel - core.runs.running_task_ids().len() as i64).max(0);
    let mut m = Map::new();
    m.insert("rate".into(), json!(rate));
    m.insert("free_slots".into(), json!(free));
    Ok(m)
}

/// ルール1つを満たすか。値が無い項目は満たさない（「でない」は満たす）
pub(crate) fn rule_holds(r: &Rule, v: Option<&Value>) -> bool {
    let num = |x: Option<&Value>| x.and_then(Value::as_f64);
    let text = |x: Option<&Value>| x.and_then(Value::as_str).map(str::to_string);
    let picked = || r.value.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>()).unwrap_or_default();
    match r.op.as_str() {
        "lt" | "le" | "gt" | "ge" | "eq" => match (num(v), r.value.as_f64()) {
            (Some(a), Some(b)) => match r.op.as_str() {
                "lt" => a < b,
                "le" => a <= b,
                "gt" => a > b,
                "ge" => a >= b,
                _ => a == b,
            },
            _ => false,
        },
        "is_true" => v.and_then(Value::as_bool) == Some(true),
        "is_false" => v.and_then(Value::as_bool) != Some(true),
        "contains" => text(v).zip(r.value.as_str()).is_some_and(|(a, b)| a.contains(b)),
        "not_contains" => !text(v).zip(r.value.as_str()).is_some_and(|(a, b)| a.contains(b)),
        "in" => text(v).is_some_and(|a| picked().contains(&a)),
        "not_in" => !text(v).is_some_and(|a| picked().contains(&a)),
        _ => false,
    }
}

/// 条件のノードを項目1つに当てる
fn filter_holds(node: &Node, item: &Item, globals: &Map<String, Value>) -> bool {
    let rules = node.rules();
    let holds = |r: &Rule| rule_holds(r, item.fields.get(&r.field).or_else(|| globals.get(&r.field)));
    if node.select("match") == "any" {
        rules.iter().any(holds)
    } else {
        rules.iter().all(holds)
    }
}

type Step<'b> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool>> + Send + 'b>>;

/// 記録に出す、項目の名前
fn item_label(core: &Core, item: &Item) -> Option<String> {
    if let Some(text) = item.fields.get("text").and_then(Value::as_str) {
        return Some(text.to_string());
    }
    let t = core.store.get_task(item.task?).ok().flatten()?;
    Some(format!("#{} {}", t.id, t.title))
}

/// きっかけから線をたどる1回分。働いたノードは画面に出し、通った道は実行の記録に残す（finish）
struct Walk<'a> {
    core: &'a SharedCore,
    wf: &'a Workflow,
    sw: Sw,
    lit: Vec<String>,
    /// 通ったノード（通った順）
    run: AutomationRun,
}

impl<'a> Walk<'a> {
    fn new(core: &'a SharedCore, wf: &'a Workflow, sw: Sw) -> Self {
        let now = now_rfc3339();
        let run = AutomationRun { state: RunState::Running, started_at: now.clone(), last_at: now, repeats: 1, ..Default::default() };
        Walk { core, wf, sw, lit: Vec::new(), run }
    }

    /// 通ったノードを記録に足す。from は前のノードと、その出口（きっかけは None）
    fn enter(&mut self, node: &Node, from: Option<(&Node, &str)>, port: &str, items: &[Item]) {
        self.run.steps.push(RunStep {
            node: node.id.clone(),
            name: node.name(),
            from: from.map(|(n, _)| n.id.clone()),
            from_port: from.map_or(String::new(), |(_, p)| p.to_string()),
            port: port.to_string(),
            count: items.len(),
            items: runlog::item_labels(items.iter().take(3).filter_map(|i| item_label(self.core, i))),
            ..Default::default()
        });
    }

    /// 今いるノードで、どうなったか。acted は、見ただけでなく何かが起きたか
    fn note(&mut self, node: &Node, result: impl Into<String>, acted: bool) {
        if let Some(s) = self.run.steps.iter_mut().rev().find(|s| s.node == node.id) {
            s.result = result.into();
            s.acted = acted;
        }
    }

    /// きっかけのノードの出口から流す。後ろのどこかが働いたら true
    async fn fire(&mut self, trigger: &Node, batch: Batch) -> Result<bool> {
        if !batch.items.is_empty() {
            self.enter(trigger, None, "", &batch.items);
        }
        let acted = self.follow(trigger, "out", batch).await?;
        if acted {
            self.lit.push(trigger.id.clone());
        }
        Ok(acted)
    }

    /// ノードの出口からつながる先へ、線の順に流す
    fn follow<'b>(&'b mut self, from: &'b Node, port: &'b str, batch: Batch) -> Step<'b> {
        Box::pin(async move {
            if batch.items.is_empty() {
                return Ok(false);
            }
            let wf = self.wf;
            let mut acted = false;
            for (next, to_port) in wf.next(&from.id, port).collect::<Vec<_>>() {
                self.enter(next, Some((from, port)), to_port, &batch.items);
                match self.step(next, to_port, batch.clone()).await {
                    Ok(true) => {
                        self.lit.push(next.id.clone());
                        acted = true;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        // 奥のノードの失敗は、奥で残してある
                        if self.run.state != RunState::Error {
                            self.run.state = RunState::Error;
                            self.run.result = clip(&format!("{e:#}"), 200);
                            self.note(next, self.run.result.clone(), true);
                        }
                        return Err(e);
                    }
                }
            }
            Ok(acted)
        })
    }

    /// ノードを入口 port から1つ動かす。働いたら true
    fn step<'b>(&'b mut self, node: &'b Node, port: &'b str, batch: Batch) -> Step<'b> {
        Box::pin(async move {
            let core = self.core;
            match node.kind {
                NodeKind::Schedule | NodeKind::Event => bail!("{}はきっかけなので、線を受け取れません", node.name()),
                // エンジンがたどるのは平らに展開した図（engine_workflow）。階層の部品は残っていない
                NodeKind::Function | NodeKind::FnInput | NodeKind::FnOutput => bail!("{}は階層の部品なので、展開してからたどります", node.name()),
                NodeKind::FindTasks if !node.flag("refresh_watches") => {
                    let statuses: Vec<TaskStatus> = node.choices("statuses").iter().filter_map(|s| TaskStatus::parse(s)).collect();
                    let watched = core.store.get_automaton()?.watched;
                    let note = match node.text("note") {
                        n if n.trim().is_empty() => batch.note(),
                        n => n,
                    };
                    let mut items = Vec::new();
                    for t in core.store.list_tasks(Some(&statuses), false)? {
                        items.push(task_item(core, &t, &note, &watched)?);
                    }
                    self.note(node, if items.is_empty() { "該当なし".into() } else { format!("{}件", items.len()) }, false);
                    self.follow(node, "out", Batch { flow: Flow::Tasks, items }).await
                }
                NodeKind::FindTasks => {
                    if !node.choices("statuses").iter().any(|s| s == "blocked") {
                        self.note(node, "ブロック中のチケットは対象外", false);
                        return Ok(false);
                    }
                    let urls = watched_urls(core, &core.store.list_watches()?)?;
                    if urls.is_empty() {
                        self.note(node, "監視対象なし", false);
                        return Ok(false);
                    }
                    self.note(node, format!("監視先 {}件を確認中", urls.len()), false);
                    runlog::progress(core, &mut self.run);
                    let output = gh_output(core, watch_args(&urls)).await?;
                    let obs = read_observation(&output, &[], &urls, true)?;
                    let active = core.store.list_watches()?.into_iter().map(|(_, w)| w.url).collect();
                    let st = core.store.update_automaton(|st| remember_watches(st, &active, obs.watched, &now_rfc3339()))?;
                    core.emit_tasks();
                    let mut items = Vec::new();
                    for t in core.store.list_tasks(Some(&[TaskStatus::Blocked]), false)? {
                        if core.store.get_watch(t.id)?.is_some_and(|w| st.watched.contains_key(&w.url)) {
                            items.push(task_item(core, &t, &node.text("note"), &st.watched)?);
                        }
                    }
                    self.note(node, format!("{}件確認", items.len()), false);
                    self.follow(node, "out", Batch { flow: Flow::Tasks, items }).await
                }
                NodeKind::GithubChanges => {
                    self.note(node, "GitHub を見ている", false);
                    runlog::progress(core, &mut self.run);
                    let held = held_issues(&core.store.list_tasks(None, false)?);
                    let watched = watched_urls(core, &core.store.list_watches()?)?;
                    let obs = fetch(core, &held, &watched).await.context("GitHub を見られませんでした")?;
                    self.observed(node, &batch.note(), obs).await
                }
                NodeKind::Counter => {
                    let times = node.num("times").max(1.0) as u32;
                    let mut reached = false;
                    let mut count = 0;
                    core.store.update_automaton(|st| {
                        let n = st.counters.entry(node.id.clone()).or_default();
                        if port == "reset" {
                            *n = 0;
                            return;
                        }
                        *n += 1;
                        count = *n;
                        if *n >= times {
                            *n = 0;
                            reached = true;
                        }
                    })?;
                    self.note(node, if port == "reset" { "数え直す".to_string() } else { format!("{count}/{times}回") }, reached);
                    if !reached {
                        return Ok(port == "reset");
                    }
                    let note = match node.text("note") {
                        n if n.trim().is_empty() => batch.note(),
                        n => n,
                    };
                    self.follow(node, "reached", Batch::tick(note, batch.items.iter().any(|i| i.manual))).await?;
                    Ok(true)
                }
                // 遂行の条件は、たどる時は素通しにする。待たせるのは順番待ちを動かす時（flush_workers）
                NodeKind::Gate => self.follow(node, "out", batch).await,
                // 開発の段階は、たどる時は素通しにする。今の段階と残りの受け入れ要件を指示に添えるのは、順番待ちを動かす時（flush_workers）
                NodeKind::Stages => self.follow(node, "out", batch).await,
                NodeKind::Filter => {
                    let globals = global_fields(core)?;
                    let (yes, no): (Vec<Item>, Vec<Item>) = batch.items.into_iter().partition(|i| filter_holds(node, i, &globals));
                    let result = match (yes.len(), no.len()) {
                        (1, 0) => "はい".to_string(),
                        (0, 1) => "いいえ".to_string(),
                        (y, n) => format!("はい {y}・いいえ {n}"),
                    };
                    self.note(node, result, false);
                    let a = self.follow(node, "yes", Batch { flow: batch.flow, items: yes }).await?;
                    let b = self.follow(node, "no", Batch { flow: batch.flow, items: no }).await?;
                    Ok(a || b)
                }
                NodeKind::Agent if node.select("session") == workflow::SESSION_TASK => {
                    if batch.flow == Flow::Tick {
                        bail!("{}はチケットの会話で作業させるので、チケットか GitHub の変化だけを流せます", node.name());
                    }
                    let before = core.store.queued_work()?.len();
                    let taken = queue_workers(core, node, self.sw, &batch.items)?;
                    let added = core.store.queued_work()?.len().saturating_sub(before);
                    self.note(node, if added > 0 { format!("{added}件を順番待ちに入れた") } else { "順番待ちのまま".into() }, added > 0);
                    Ok(taken)
                }
                NodeKind::Agent if is_planner(node) => {
                    let items = to_plan(core, node, batch.items)?;
                    Ok(self.hand_over(node, Batch { flow: batch.flow, items }))
                }
                NodeKind::Agent => Ok(self.hand_over(node, batch)),
                NodeKind::TaskAction => {
                    if batch.flow == Flow::Tick {
                        bail!("{}にはチケットか GitHub の変化だけを流せます", node.name());
                    }
                    let moved = task_action(core, node, self.sw, &batch.items).await?;
                    let acted = !moved.is_empty();
                    // 指示を決めるだけの操作は、まだ何も動かしていない（動かすのは後ろの実行役）
                    let result = if acted {
                        format!("{}件", moved.len())
                    } else if !self.sw.agent && !batch.items.is_empty() {
                        let reason = if self.sw.autopilot { "初期設定が未完了" } else { "自動実行がオフ" };
                        let action = if node.select("op") == "retry" { "再試行を予約しませんでした" } else { "操作を実行しませんでした" };
                        format!("{reason}のため{action}")
                    } else {
                        "動かす物が無い".into()
                    };
                    self.note(node, result, acted && node.select("op") != "instruct");
                    // 動かした後のチケットの中身で後ろへ流す（エラーの値は残す）
                    let watched = core.store.get_automaton()?.watched;
                    let mut items = Vec::new();
                    for mut item in moved {
                        let Some(t) = item.task.and_then(|id| core.store.get_task(id).ok().flatten()) else { continue };
                        for (k, v) in task_fields(core, &t, &watched)? {
                            item.fields.insert(k, v);
                        }
                        items.push(item);
                    }
                    self.follow(node, "done", Batch { flow: Flow::Tasks, items }).await?;
                    Ok(acted)
                }
            }
        })
    }

    /// AI エージェントに項目をためる。まだたまっていなかった分だけを、起きたこととして記録する
    fn hand_over(&mut self, node: &Node, batch: Batch) -> bool {
        let len = || self.core.agent_queue.lock().unwrap().get(&node.id).map_or(0, Vec::len);
        let before = len();
        let taken = enqueue(self.core, node, batch);
        let added = len() - before;
        self.note(node, if added > 0 { format!("{added}件を渡した") } else { "渡してある".into() }, added > 0);
        taken
    }

    /// GitHub で見た様子を前回と比べ、変化を1件ずつ流す（gh の後半。テストはここに様子を渡す）
    /// note はきっかけの一言（ノードに一言があればそちらを使う）
    async fn observed(&mut self, node: &Node, note: &str, mut obs: Observation) -> Result<bool> {
        let core = self.core;
        let own = node.text("note");
        let note = if own.trim().is_empty() { note } else { own.as_str() };
        // 見張りは比べる様子に入れない（待っている状態になったかだけを見る）
        let watched = std::mem::take(&mut obs.watched);
        let active: std::collections::BTreeSet<_> = core.store.list_watches()?.into_iter().map(|(_, w)| w.url).collect();
        let now = now_rfc3339();
        let filter = DiffFilter::of(node);
        let mut changes = Vec::new();
        core.store.update_automaton(|st| {
            let settled = match st.baselines.get(&node.id) {
                Some(base) => {
                    let s = settle(base, obs.clone());
                    changes = diff_with(base, &s, &filter);
                    s
                }
                // 初めて見た時は比べる前回が無い。出ている自分の PR だけを、出た PR として伝える（レビューを始めるため）
                None => {
                    if filter.pr_head {
                        changes = obs.prs.iter().map(|(url, p)| new_head(url, p, true)).collect();
                    }
                    obs.clone()
                }
            };
            st.baselines.insert(node.id.clone(), settled);
            remember_watches(st, &active, watched, &now);
            st.last_beat_at = Some(now.clone());
        })?;
        if !active.is_empty() {
            core.emit_tasks();
        }
        core.update_engine(|e| e.last_beat_at = Some(now));
        self.note(node, if changes.is_empty() { "変化なし".into() } else { format!("変化 {}件", changes.len()) }, !changes.is_empty());
        if changes.is_empty() {
            self.follow(node, "none", Batch::tick(note.to_string(), false)).await?;
            self.lit.push(node.id.clone());
            return Ok(true);
        }
        let tasks = core.store.list_tasks(None, false)?;
        let watches = core.store.list_watches()?;
        let watched = core.store.get_automaton()?.watched;
        let mut items = Vec::new();
        for c in changes {
            let task = task_for(&tasks, &watches, &c.url);
            // 扱うチケットがあれば、そのチケットの項目（状態・担当・工程など）も条件で使える
            let mut fields = match task.and_then(|id| tasks.iter().find(|t| t.id == id)) {
                Some(t) => task_fields(core, t, &watched)?,
                None => Map::new(),
            };
            fields.insert("change".into(), c.kind.into());
            fields.insert("has_task".into(), task.is_some().into());
            fields.insert("text".into(), c.text.into());
            fields.insert("url".into(), c.url.into());
            items.push(Item { note: note.to_string(), task, fields, window_reset:None, manual: false });
        }
        self.follow(node, "out", Batch { flow: Flow::Changes, items }).await?;
        self.lit.push(node.id.clone());
        Ok(true)
    }

    /// 働いたノードを画面に出し、通った道を実行の記録に残す
    fn finish(mut self) {
        if !self.run.steps.is_empty() {
            if self.run.state != RunState::Error {
                self.run.state = if self.run.steps.iter().any(|s| s.acted) { RunState::Done } else { RunState::Quiet };
            }
            runlog::finish(self.core, std::mem::take(&mut self.run));
        }
        if self.lit.is_empty() {
            return;
        }
        let now = now_rfc3339();
        self.core.update_engine(|e| {
            for id in self.lit {
                e.nodes.insert(id, now.clone());
            }
        });
    }
}

/// その場で終わる流れ（チケットの出来事）を動かす。これらの線の先に GitHub を見るノードは無い（workflow::validate が保証する）
fn run_now<T>(f: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match f.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(v) => v,
        std::task::Poll::Pending => bail!("その場で終わらない動作がつながっています"),
    }
}

// ---- きっかけ ----

/// 定期のノード・PR の修正が終わった出来事: 合図を流す
async fn fire_tick(core: &SharedCore, wf: &Workflow, node: &Node) -> Result<()> {
    let mut w = Walk::new(core, wf, Sw::read(core)?);
    let r = w.fire(node, Batch::tick(node.text("note"), false)).await;
    w.finish();
    r.map(|_| ())
}

/// 利用者がアシスタントに収集を頼んだ（出来事「チャットで収集を頼まれた」）。AI エージェントを起こせたら true（動いていれば、終わってから渡す）
pub async fn request_collect(core: &SharedCore) -> Result<bool> {
    let wf = engine_workflow(core)?;
    let nodes: Vec<&Node> = wf.events("requested").collect();
    if nodes.is_empty() {
        bail!("オートメーションに出来事「チャットで収集を頼まれた」のきっかけがありません");
    }
    let sw = Sw::read(core)?;
    let mut w = Walk::new(core, &wf, sw);
    let before: Vec<String> = core.agent_queue.lock().unwrap().keys().cloned().collect();
    let mut r = Ok(());
    for node in nodes {
        if let Err(e) = w.fire(node, Batch::tick(node.text("note"), true)).await {
            r = Err(e);
            break;
        }
    }
    w.finish();
    r?;
    let queued: Vec<String> = core.agent_queue.lock().unwrap().keys().filter(|k| !before.contains(k)).cloned().collect();
    Ok(flush_agents(core, &wf, sw, Some(&queued)).await? > 0)
}

/// 実行役がエラーで終わった（要対応にする前。出来事「AI の作業がエラーで終わった」）。図の動作が引き受けたら true（やり直す等）。引き受けなければ人に回す
pub fn on_run_error(core: &SharedCore, id: i64, message: &str, window_reset: Option<chrono::DateTime<chrono::Utc>>) -> Result<bool> {
    let wf = engine_workflow(core)?;
    let Some(t) = core.store.get_task(id)? else { return Ok(false) };
    let watched = core.store.get_automaton()?.watched;
    let mut w = Walk::new(core, &wf, Sw::read(core)?);
    let mut acted = Ok(false);
    for node in wf.events("run_error") {
        let mut item = task_item(core, &t, &node.text("note"), &watched)?;
        item.fields.insert("error".into(), Value::from(message));
        item.window_reset = window_reset;
        item.fields.insert("transient".into(), Value::from(window_reset.is_some() || orchestrator::is_transient(message)));
        match run_now(w.fire(node, Batch { flow: Flow::Tasks, items: vec![item] })) {
            Ok(a) => acted = acted.map(|b| a || b),
            Err(e) => {
                acted = Err(e);
                break;
            }
        }
    }
    w.finish();
    acted
}

/// チケットが要対応・ブロックになった（Core::toast の要対応・ブロック・エラー。出来事「チケットが要対応・ブロックになった」）。人に見せる前に図に流す。
/// 秘書がチャットで結果を待たせているチケットは秘書が受け答えするので流さない
pub fn on_settled(core: &SharedCore, task_id: i64, kind: &str) {
    if core.secretary.is_awaiting(task_id) {
        return;
    }
    if let Err(e) = (|| -> Result<()> {
        let sw = Sw::read(core)?;
        if !sw.agent {
            return Ok(());
        }
        let wf = engine_workflow(core)?;
        let nodes: Vec<&Node> = wf.events("settled").filter(|n| n.choices("statuses").iter().any(|s| s == kind)).collect();
        if nodes.is_empty() {
            return Ok(());
        }
        let Some(t) = core.store.get_task(task_id)? else { return Ok(()) };
        if matches!(t.status, TaskStatus::NeedsYou | TaskStatus::Blocked) && t.status.as_str() == kind
            && core.runs.defer_settlement(task_id, t.status) {
            return Ok(());
        }
        let watched = core.store.get_automaton()?.watched;
        let mut w = Walk::new(core, &wf, sw);
        let mut r = Ok(false);
        for node in nodes {
            let item = task_item(core, &t, &node.text("note"), &watched)?;
            r = run_now(w.fire(node, Batch { flow: Flow::Tasks, items: vec![item] }));
            if r.is_err() {
                break;
            }
        }
        w.finish();
        if matches!(r, Ok(true)) {
            core.store.arrived.notify_one();
        }
        r.map(drop)
    })() {
        log::warn!("#{task_id} を止まった時の流れに回せません: {e:#}");
    }
}

// ---- AI エージェント ----

/// 計画役（チケットが踏む段階を決める道具 plan_task を持つ AI エージェント）か
fn is_planner(n: &Node) -> bool {
    n.kind == NodeKind::Agent && n.select("session") != workflow::SESSION_TASK && n.choices("tools").iter().any(|t| t == "plan_task")
}

/// 計画役に渡した印（履歴の kind）。段階が決まる・人が書き込むまでの間に、同じチケットを2度渡さない
const PLAN_ASKED: &str = "plan_ask";

/// 計画役に流れてきたチケットのうち、これから段階を決めさせるものを残す。
/// - もう段階が決まっているチケットは渡さない
/// - 動いている計画役に渡してあるチケットは、渡し直さない・人にも回さない（今まさに決めている。終わった時に agents_done が確かめる）
/// - 計画役に1度渡したのに決まっていないチケットは、人に回す（黙って段階なしにしない・何度も渡し直さない）
fn to_plan(core: &Core, node: &Node, items: Vec<Item>) -> Result<Vec<Item>> {
    let given = core.agent_given.lock().unwrap().get(&node.id).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for item in items {
        // チケットでない項目（合図・GitHub の変化）は、そのまま渡す
        if item.task.is_none() {
            out.push(item);
            continue;
        }
        let Some(t) = item.task.and_then(|id| core.store.get_task(id).ok().flatten()) else { continue };
        if t.plan.is_some() || t.status != TaskStatus::Todo || core.runs.is_task_running(t.id) || given.contains(&t.id) {
            continue;
        }
        if core.store.has_pending_approval(t.id)? {
            core.store.put_back_arrivals([t.id]);
            continue;
        }
        if core.store.count_events_since_progress(t.id, PLAN_ASKED, "")? > 0 {
            ask_human_after_planner(core, node, &t)?;
            continue;
        }
        out.push(item);
    }
    Ok(out)
}

/// 計画役に渡しても段階が決まらなかったチケットを、分かっていれば失敗の理由を添えて人に回す
fn ask_human_after_planner(core: &Core, node: &Node, t: &Task) -> Result<()> {
    let needs = match last_failure(core, t.id, &node.name())? {
        Some(why) => prompts::plan_failed(&why),
        None => prompts::PLAN_UNDECIDED.to_string(),
    };
    ask_human_to_plan(core, t, &needs)
}

/// この AI エージェントに渡した後に残った、失敗の理由（最後の1つ）
fn last_failure(core: &Core, id: i64, name: &str) -> Result<Option<String>> {
    let prefix = orchestrator::agent_failure_prefix(name);
    if core.store.count_events_since_progress(id, "error", &prefix)? == 0 {
        return Ok(None);
    }
    Ok(core.store.list_events(id, 50)?.into_iter().rev().find(|e| e.kind == "error" && e.text.starts_with(&prefix)).map(|e| e.text))
}

/// 踏む段階が決まらないチケットを人に回す。人が詳細パネルで段階を決めると、新着に戻る（phases::set_plan）
pub fn ask_human_to_plan(core: &Core, t: &Task, needs: &str) -> Result<()> {
    core.store.update_task(t.id, TaskPatch {
        planning_from: Some(t.updated_at.clone()), status: Some(TaskStatus::NeedsYou), needs: Some(needs.to_string()), ..Default::default()
    })?;
    core.emit_tasks();
    core.show_toast("needs_you", format!("#{} {needs}", t.id), Some(t.id));
    Ok(())
}

/// 本人が再開を予約したので、同じ停止を別のエージェントに判断させない。
pub(crate) fn forget_queued_task(core: &Core, id: i64) {
    for items in core.agent_queue.lock().unwrap().values_mut() {
        items.retain(|i| i.task != Some(id) || i.manual);
    }
}

/// AI エージェントに項目をためる（同じチケット・同じ変化・同じ合図は1つにまとめる）
fn enqueue(core: &Core, node: &Node, batch: Batch) -> bool {
    let mut q = core.agent_queue.lock().unwrap();
    let queue = q.entry(node.id.clone()).or_default();
    for item in batch.items {
        let same = |i: &Item| match (i.task, item.task) {
            // 同じチケットは1件にまとめる。GitHub の変化は変化ごとに別に渡す
            (Some(a), Some(b)) => a == b && i.fields.get("text") == item.fields.get("text"),
            (None, None) => i.fields == item.fields && i.note == item.note,
            _ => false,
        };
        match queue.iter_mut().find(|i| same(i)) {
            Some(i) if i.fields.get("watch_failed") == Some(&Value::Bool(true)) || item.fields.get("watch_failed") == Some(&Value::Bool(true)) => {
                let manual = i.manual;
                *i = item;
                i.manual |= manual;
            }
            Some(i) => i.manual |= item.manual,
            None => queue.push(item),
        }
    }
    true
}

/// AI エージェントに渡すチケット1行（今のチケットの状態で作る）
fn task_line(t: &Task, item: &Item) -> String {
    let mut line = json!({
        "id": t.id,
        "title": t.title,
        "status": t.status.as_str(),
        "executor": t.executor.as_str(),
        "updatedAt": t.updated_at,
        "why": item.note,
        "pushes": item.fields.get("pushes").cloned().unwrap_or(Value::from(0)),
    });
    if let Some(p) = t.phase {
        line["phase"] = crate::phases::label_of(t.stages(), p).into();
    }
    for (k, v) in [("needs", &t.needs), ("blocker", &t.blocker)] {
        if let Some(v) = v.as_deref().filter(|v| !v.trim().is_empty()) {
            line[k] = v.into();
        }
    }
    if let Some(v) = item.fields.get("error") {
        line["error"] = v.clone();
    }
    // GitHub の変化から来たチケットは、その変化を添える
    if let Some(v) = item.fields.get("text") {
        line["change"] = v.clone();
    }
    line.to_string()
}

/// ためた項目を AI エージェントに渡して起こす（ノードごとに1つ・空いている時だけ）。only を渡すとそのノードだけ。起こした数を返す
async fn flush_agents(core: &SharedCore, wf: &Workflow, sw: Sw, only: Option<&[String]>) -> Result<usize> {
    let mut started = 0;
    let mut errors = Vec::new();
    for node in wf.nodes.iter().filter(|n| n.enabled && n.kind == NodeKind::Agent && n.select("session") != workflow::SESSION_TASK) {
        if only.is_some_and(|o| !o.contains(&node.id)) {
            continue;
        }
        let ready = {
            let q = core.agent_queue.lock().unwrap();
            q.get(&node.id).is_some_and(|items| !items.is_empty() && (sw.agent || items.iter().any(|i| i.manual)))
        };
        if !ready
            || core.runs.is_agent_running(&node.id)
            || rate_limited(core, node.num("rate_ceiling") / 100.0)
            || runner::ensure_ready(core).is_err()
        {
            continue;
        }
        let mut queued = core.agent_queue.lock().unwrap().remove(&node.id).unwrap_or_default();
        // 待っている間に復旧・停止・監視先変更があった時は、古い失敗を理由に起こさない。
        queued.retain(|i| current_watch_request(core, i).unwrap_or_else(|e| {
            errors.push(format!("監視結果の再確認: {e:#}"));
            false
        }));
        if queued.is_empty() {
            continue;
        }
        match run_one(core, node, &queued) {
            Ok(true) => started += 1,
            Ok(false) => {
                core.agent_queue.lock().unwrap().insert(node.id.clone(), queued);
            }
            Err(e) => {
                core.agent_queue.lock().unwrap().insert(node.id.clone(), queued);
                errors.push(format!("{}: {e:#}", node.name()));
            }
        }
    }
    if !errors.is_empty() {
        bail!("{}", errors.join(" / "));
    }
    Ok(started)
}

fn current_watch_request(core: &Core, item: &Item) -> Result<bool> {
    if let Some(id) = item.task && core.store.has_resume_once(id)? {
        return Ok(false);
    }
    if item.fields.get("watch_reason").and_then(Value::as_str) != Some(&item.note) {
        return Ok(true);
    }
    let Some(id) = item.task else { return Ok(false) };
    let Some(t) = core.store.get_task(id)? else { return Ok(false) };
    if t.status != TaskStatus::Blocked || !pushable(core, &t)? {
        return Ok(false);
    }
    let current = task_fields(core, &t, &core.store.get_automaton()?.watched)?;
    Ok(current["watch_failed"] == true && current["watch_reason"] == item.fields["watch_reason"])
}

/// AI エージェントを1回起こす。渡すチケットが全部、実行中・完了・消えていたら起こさない
fn run_one(core: &SharedCore, node: &Node, queued: &[Item]) -> Result<bool> {
    let name = node.name();
    let mut lines = Vec::new();
    let mut tasks = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for item in queued {
        match item.task {
            Some(id) => {
                let Some(t) = core.store.get_task(id)? else { continue };
                if t.status.is_closed() || t.status == TaskStatus::Running || core.runs.is_task_running(id)
                    || orchestrator::interrupted_limited_run(&t) {
                    continue;
                }
                // 順番を待つ間に段階が決まったチケットは、計画役に決め直させない
                if is_planner(node) {
                    if t.plan.is_some() || t.status != TaskStatus::Todo { continue; }
                    if core.store.has_pending_approval(id)? {
                        core.store.put_back_arrivals([id]);
                        continue;
                    }
                }
                lines.push(task_line(&t, item));
                tasks.push((id, item.note.clone()));
            }
            None => {
                if let Some(text) = item.fields.get("text").and_then(Value::as_str) {
                    lines.push(format!("- {text}"));
                }
                if !item.note.is_empty() && !notes.contains(&item.note) {
                    notes.push(item.note.clone());
                }
            }
        }
    }
    let has_ticks = queued.iter().any(|i| i.task.is_none());
    if !has_ticks && tasks.is_empty() {
        return Ok(false);
    }
    let settings = core.store.get_settings()?;
    let st = core.store.get_automaton()?;
    let now = now_rfc3339();
    let open = core.store.list_tasks(None, false)?;
    let mut given: Vec<String> = queued.iter().filter(|i| i.task.is_none_or(|id| tasks.iter().any(|(t, _)| *t == id))).filter_map(|i| item_label(core, i)).collect();
    if given.is_empty() {
        given.clone_from(&notes);
    }
    let prompt = prompts::agent_prompt(
        &node.text("prompt"),
        &prompts::AgentVars {
            items: &lines,
            notes: &notes,
            now: &now,
            last_run: st.agent_runs.get(&node.id).map(String::as_str),
            settings: &settings,
            open_tasks: &open,
        },
    );
    if !orchestrator::run_agent(core, &node.id, &name, &node.text("system"), prompt, tasks.iter().map(|(id, _)| *id).collect(), given)? {
        return Ok(false);
    }
    if !tasks.is_empty() {
        core.agent_given.lock().unwrap().entry(node.id.clone()).or_default().extend(tasks.iter().map(|(id, _)| *id));
    }
    for (id, why) in &tasks {
        core.store.add_event(*id, "drive", &format!("{name}に渡す: {why}"))?;
        if queued.iter().any(|i| i.task == Some(*id) && i.fields.get("watch_reason").and_then(Value::as_str) == Some(why)) {
            core.store.add_event(*id, "watch_review", why)?;
        }
        if is_planner(node) {
            core.store.add_event(*id, PLAN_ASKED, &format!("{name}が段階を決める"))?;
        }
    }
    let first = lines.first().cloned().or_else(|| notes.first().cloned()).unwrap_or_default();
    let reason = clip(&format!("{name}: {}", first.trim_start_matches("- ")), 80);
    core.store.update_automaton(|st| {
        st.agent_runs.insert(node.id.clone(), now.clone());
        st.last_wake_at = Some(now.clone());
        st.last_wake_reason = Some(reason.clone());
    })?;
    core.update_engine(|e| {
        e.last_wake_at = Some(now.clone());
        e.last_wake_reason = Some(reason);
        e.nodes.insert(node.id.clone(), now);
    });
    Ok(true)
}

// ---- 実行役（AI エージェントがチケットの会話で作業する） ----

/// 推進役の push_task が順番待ちに入れた印（ノードの id の代わり）
const PUSHED: &str = "push";
// まだ着手できない新着への初回指示。本人が答える間も保持し、通常の再開予約と区別する。
pub(crate) const PUSH_AFTER_PLAN: &str = "push:plan";

fn is_push(worker: &str) -> bool {
    matches!(worker, PUSHED | PUSH_AFTER_PLAN)
}

pub(crate) fn held_for_human(worker: &str, t: &Task) -> bool {
    t.status != TaskStatus::Todo && (worker == PUSH_AFTER_PLAN ||
        (t.plan.is_none() && t.needs.as_deref().is_some_and(|s| s.starts_with(prompts::PLAN_NEEDS_PREFIX))))
}

// 計画役のノードがある図でも、条件や配線によっては新着の経路がそこで終わる。
// 新着の取り込み前・別の役から流れている途中と、渡し先がなかった場合とを区別する。
fn in_planning_flow(core: &Core, id: i64) -> bool {
    core.store.awaiting_arrival(id)
        || core.agent_queue.lock().unwrap().values().any(|items| items.iter().any(|item| item.task == Some(id)))
        || core.agent_given.lock().unwrap().values().any(|tasks| tasks.contains(&id))
}
/// 「チケットを操作」が決めた実行役への指示を、項目に付けて後ろへ運ぶ鍵
const INSTRUCTIONS: &str = "instructions";

/// チケットの会話で作業させる AI エージェント（実行役）か
fn is_worker(n: &Node) -> bool {
    n.kind == NodeKind::Agent && n.select("session") == workflow::SESSION_TASK
}

/// チケット id を作業させている実行役のノード（id と名前。実行の記録に使う）。図を通さずに着手させた時は、図の最初の実行役
pub(crate) fn worker_node(core: &Core, id: i64) -> (String, String) {
    if let Some(n) = core.worker_of.lock().unwrap().get(&id) {
        return n.clone();
    }
    let found = engine_workflow(core).ok().and_then(|wf| wf.nodes.into_iter().find(|n| n.enabled && is_worker(n)));
    found.map_or_else(|| (String::new(), "実行役".into()), |n| (n.id.clone(), n.name()))
}

/// ノードより前（線をさかのぼった先）にある、有効な「遂行の条件」
fn gates_before<'a>(wf: &'a Workflow, id: &str) -> Vec<&'a Node> {
    upstream(wf, id, NodeKind::Gate)
}

pub(crate) fn resume_usage_ceiling(wf: &Workflow) -> f64 {
    let worker = wf.nodes.iter().find(|n| n.enabled && is_worker(n));
    let gates = worker.map(|n| gates_before(wf, &n.id)).unwrap_or_default();
    let ceiling = gates.iter().map(|n| n.num("rate_ceiling")).reduce(f64::min)
        .unwrap_or_else(|| worker.map_or(95.0, |n| n.num("rate_ceiling")));
    ceiling / 100.0
}

pub(crate) fn resume_usage_limited(core: &Core, wf: &Workflow) -> bool {
    rate_limited(core, resume_usage_ceiling(wf))
}

/// チケットの今の段階と、まだ満たしていない受け入れ要件（図の「開発の段階」が、再開させる実行役への指示に添える）。
/// 段階はそのチケットが踏む並び（Task.plan）で見る。段階の決まりに従わせないチケット・確認役の段階にいるチケットは None
fn stage_brief(core: &Core, t: &Task) -> Result<Option<String>> {
    let rules = t.stages();
    let Some(phase) = t.phase.filter(|p| phases::governed(t) && phases::is_worker_stage(rules, *p)) else { return Ok(None) };
    let at = phases::index_of(rules, phase).map_or(0, |i| i + 1);
    let label = phases::label_of(rules, phase);
    // リポジトリは調べない（対象を絞った項目も落とさずに出す。受け取る時の検査が正）
    let items = phases::acceptance_for(rules, phase, None);
    let saved: Vec<_> = core.store.list_board_task_checks()?.into_iter().filter(|c| c.task_id == t.id && c.phase == phase).collect();
    let mut lines = vec![format!("今の段階は「{label}」（この仕事が踏む {} 段階の {at} 番目）。", rules.len())];
    let left: Vec<String> = items
        .iter()
        .filter_map(|i| match saved.iter().find(|c| c.id == i.id) {
            Some(c) if c.status == CheckStatus::Ok => None,
            Some(c) if c.status == CheckStatus::Ng => Some(format!("- {}:{} {}（前回は要修正: {}）", phase.as_str(), i.id, i.title, c.fix)),
            Some(c) => Some(format!("- {}:{} {}（前回は人の確認が要るとした: {}）", phase.as_str(), i.id, i.title, c.fix)),
            None => Some(format!("- {}:{} {}（まだ確かめていない）", phase.as_str(), i.id, i.title)),
        })
        .collect();
    if items.is_empty() {
        lines.push("この段階に受け入れ要件は無い。作業を終えたら次の段階へ進める。".into());
    } else if left.is_empty() {
        lines.push(format!("この段階の受け入れ要件は {} 項目とも満たしている。report で次の段階へ進める。", items.len()));
    } else {
        lines.push(format!("この段階の受け入れ要件 {} 項目のうち、残りは {} 項目。全て満たしてから report で次の段階へ進める:", items.len(), left.len()));
        lines.extend(left);
    }
    Ok(Some(lines.join("\n")))
}

/// ノードより前（線をさかのぼった先）にある、有効なその種類のノード
fn upstream<'a>(wf: &'a Workflow, id: &str, kind: NodeKind) -> Vec<&'a Node> {
    let mut seen = vec![id.to_string()];
    let mut gates = Vec::new();
    let mut at = 0;
    while at < seen.len() {
        let to = seen[at].clone();
        for e in wf.edges.iter().filter(|e| e.to == to) {
            if seen.contains(&e.from) {
                continue;
            }
            seen.push(e.from.clone());
            if let Some(n) = wf.node(&e.from).filter(|n| n.enabled && n.kind == kind) {
                gates.push(n);
            }
        }
        at += 1;
    }
    gates
}

/// チケットが、遂行の条件（5時間枠の使用率と、足したルール）を今満たしているか
fn usage_wait(core: &Core, ceiling: f64) -> Option<String> {
    let engine = core.engine.lock().unwrap();
    let usage = engine.rate_limit_utilization.filter(|u| *u >= ceiling / 100.0)?;
    let expiry = engine.rate_limit_expires_at.filter(|_| engine.rate_limit_reset_known)
        .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
        .map(|at| format!(" · {} に再判定", at.with_timezone(&chrono::Local).format("%H:%M")))
        .unwrap_or_else(|| " · 利用枠の更新時刻は不明".into());
    Some(format!("5時間枠 {:.0}% 使用 · 上限 {ceiling}%{expiry}", usage * 100.0))
}

fn gate_wait(core: &Core, gate: &Node, t: &Task) -> Result<Option<String>> {
    if let Some(reason) = usage_wait(core, gate.num("rate_ceiling")) {
        return Ok(Some(reason));
    }
    if !gate.rules().is_empty() {
        let item = task_item(core, t, "", &core.store.get_automaton()?.watched)?;
        if !filter_holds(gate, &item, &global_fields(core)?) {
            return Ok(Some(format!("条件待ち · {}", gate.name())));
        }
    }
    Ok(None)
}

/// チケットの会話で作業させる AI エージェント: 流れてきたチケットを、項目の値で埋めた指示ごと順番待ちに入れる。
/// すでに順番待ちのチケット（推進役や別の実行役が先に決めた）は置き換えない。入れた・入っていたら true
fn queue_workers(core: &Core, node: &Node, sw: Sw, items: &[Item]) -> Result<bool> {
    let mut taken = false;
    let mut added = false;
    for item in items {
        let Some(t) = item.task.and_then(|id| core.store.get_task(id).ok().flatten()) else { continue };
        if !sw.agent || t.status.is_closed() || t.executor == Executor::Human || core.runs.is_task_running(t.id)
            || automation_paused(&t) {
            continue;
        }
        taken = true;
        if core.store.is_queued(t.id)? {
            continue;
        }
        // 前の「チケットを操作」が指示を決めていればそれを、無ければこのノードの指示を使う
        let instructions = match item.fields.get(INSTRUCTIONS).and_then(Value::as_str) {
            Some(decided) => decided.to_string(),
            None => fill(core, &node.text("prompt"), item),
        };
        if item.fields.get("watch_met") == Some(&Value::Bool(true)) {
            let Some(watch) = core.store.get_watch(t.id)? else { continue };
            if item.fields["waiting_for"] != format!("{} が{}",watch.url,watch.until.label())
                || !core.store.queue_watch_work(t.id,&node.id,instructions.trim(),&watch)? { continue; }
        } else if !core.store.queue_work_if_free(t.id, &node.id, instructions.trim())? {
            continue;
        }
        added = true;
        core.store.add_event(t.id, "drive", &format!("{}に渡す: {}", node.name(), item.note))?;
    }
    if added {
        core.emit_tasks();
    }
    Ok(taken)
}

/// 順番待ちのチケットを、ボードの並び順で実行役に動かす。同時実行の上限・待たせる時刻（やり直し）・5時間枠はここで守る。動かした数を返す
async fn flush_workers(core: &SharedCore, wf: &Workflow, sw: Sw) -> Result<usize> {
    flush_workers_at(core, wf, sw, chrono::Local::now().fixed_offset()).await
}

async fn flush_workers_at(core: &SharedCore, wf: &Workflow, sw: Sw, now: chrono::DateTime<chrono::FixedOffset>) -> Result<usize> {
    use crate::models::{StartupCause, StartupWait};
    let queue = core.store.queued_work()?;
    let mut waits = BTreeMap::new();
    let mut startup = BTreeMap::new();
    if queue.is_empty() {
        if !core.engine.lock().unwrap().worker_waits.is_empty() {
            core.update_engine(|e| {
                e.worker_waits.clear();
                e.startup_waits.clear();
            });
        }
        return Ok(0);
    }
    let max_parallel = core.store.get_settings()?.max_parallel;
    let mut started = 0;
    let mut removed = false;
    for w in queue {
        let id = w.task_id;
        let start = core.runs.start_lock(id);
        let Ok(starting) = start.try_lock() else { continue };
        let Some(t) = core.store.get_task(id)? else { continue };
        if t.updated_at != w.task_updated_at {
            continue;
        }
        // 順番待ちに入れたノードが図に残っているか。実行役でなくなったノード（指示を決める部品に変わった昔の実行役）と
        // 推進役が入れたチケットは、図の最初の実行役が、その条件で引き受ける
        let listed = is_push(&w.worker) || wf.nodes.iter().any(|n| n.id == w.worker && n.enabled);
        let node = wf.nodes.iter().find(|n| n.id == w.worker && n.enabled && is_worker(n)).or_else(|| wf.nodes.iter().find(|n| n.enabled && is_worker(n)));
        // 終わった・人の担当になった・ほかで始まったチケットと、図から外されたノードが入れたチケットは順番待ちから外す
        if t.status.is_closed() || t.executor == Executor::Human || core.runs.is_task_running(id) || !listed
            || automation_paused(&t) {
            removed |= core.store.take_queued_work(&w)?;
            continue;
        }
        if held_for_human(&w.worker, &t) || core.store.has_pending_approval(id)? {
            continue;
        }
        // 推進役の指示を保持したまま、新着の経路で計画を先に決める。
        // まだ人に聞いている間は実行の予約として扱わない。
        if t.plan.is_none() && t.status == TaskStatus::Todo && !gate::is_gate_or_fix(&t) {
            if !sw.agent { continue; }
            let planner = wf.nodes.iter().any(|n| n.enabled && is_planner(n));
            if planner && (!is_push(&w.worker) || in_planning_flow(core, id)) {
                waits.insert(id, "計画役の判断待ち".into());
            } else if planner {
                ask_human_to_plan(core, &t, &prompts::plan_failed("新着のチケットが計画役に届きませんでした"))?;
            } else if is_push(&w.worker) || core.store.take_queued_work(&w)? {
                ask_human_to_plan(core, &t, prompts::PLAN_NO_PLANNER)?;
            }
            continue;
        }
        // 図の「遂行の条件」: 実行役の前にある条件を、全部満たすまで待つ
        let gates = node.map(|n| gates_before(wf, &n.id)).unwrap_or_default();
        for gate in &gates {
            if let Some(reason) = gate_wait(core, gate, &t)? {
                waits.insert(id, reason);
                break;
            }
        }
        if waits.contains_key(&id) {
            continue;
        }
        // 使用率の上限は、遂行の条件があればそこで見ている。無い実行役は、自分の上限で待つ
        if gates.is_empty() && let Some(reason) = usage_wait(core, node.map_or(95.0, |n| n.num("rate_ceiling"))) {
            waits.insert(id, reason);
            continue;
        }
        let due = w.not_before.as_deref().and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok()).is_none_or(|at| at <= now);
        if !sw.agent || !due {
            continue;
        }
        // このマシンで動かす実行役だけが枠を使う（Claude Desktop の会話は使わない）
        let here = orchestrator::executor_for(core, t.executor)? == Executor::Background && !(t.executor == Executor::Desktop && t.session_id.is_some());
        if here {
            // フォルダーや手順が一時的に使えなくても、指示・監視先・再開時刻を失わない。
            if let Err((cause, error)) = runner::ensure_ready(core)
                .map_err(|e| (StartupCause::Agent, e))
                .and_then(|_| orchestrator::task_cwd(core, &t).map_err(|e| (StartupCause::Workspace, e)))
                .and_then(|_| orchestrator::poteto_mode_for(core, &t).map_err(|e| (StartupCause::Pstack, e))) {
                startup.insert(id, StartupWait { cause, updated_at: t.updated_at.clone() });
                waits.insert(id, format!("起動待ち · {error}"));
                continue;
            }
            if core.runs.running_task_ids().len() as i64 >= max_parallel {
                waits.insert(id, format!("同時実行の上限 · {max_parallel} 件が実行中"));
                continue;
            }
        }
        // 図の「開発の段階」: 再開させる指示に、チケットの今の段階と、まだ満たしていない受け入れ要件を添える
        // （新しく着手するチケットは、最初の指示が段階の決まりを全て持っている）
        let staged = node.is_some_and(|n| !upstream(wf, &n.id, NodeKind::Stages).is_empty()) && !w.instructions.trim().is_empty();
        let instructions = match staged.then(|| stage_brief(core, &t)).transpose()?.flatten() {
            Some(brief) => format!("{}\n\n{brief}", w.instructions.trim()),
            None => w.instructions.clone(),
        };
        if !Sw::read(core)?.agent { continue; }
        if !core.store.claim_work(&w)? {
            if w.watch_resume.is_some() { waits.insert(id,"監視条件の再確認待ち".into()); }
            continue;
        }
        if let Some(n) = node {
            core.worker_of.lock().unwrap().insert(id, (n.id.clone(), n.name()));
        }
        let r = work(core, &t, &instructions, w.watch_resume.is_some(), &starting);
        core.worker_of.lock().unwrap().remove(&id);
        match r {
            Ok(()) => {
                started += 1;
                // Claude Desktop の会話はこのマシンの実行役の枠で動かないので、頼んだことだけを記録する
                if t.executor == Executor::Desktop && !here && let Some(n) = node {
                    let log = runlog::begin_ai(core, RunSource::Work, &n.id, &n.name(), Some(id), vec![format!("#{id} {}", t.title)]);
                    runlog::end_ai(core, log, RunState::Done, "Claude Desktop の会話に頼んだ");
                }
            }
            Err(e) => {
                // 同じ失敗を繰り返さないよう人に回す
                log::warn!("実行役 #{id}: {e:#}");
                let needs = format!("実行役に渡せませんでした: {e}");
                core.store.update_task(id, TaskPatch { status: Some(TaskStatus::NeedsYou), needs: Some(needs.clone()), ..Default::default() })?;
                core.store.add_event(id, "error", &needs)?;
                core.emit_tasks();
                core.toast("error", format!("#{id} {needs}"), Some(id));
            }
        }
    }
    if removed {
        core.emit_tasks();
    }
    let changed = {
        let engine = core.engine.lock().unwrap();
        engine.worker_waits != waits || engine.startup_waits != startup
    };
    if changed {
        core.update_engine(|e| {
            e.worker_waits = waits;
            e.startup_waits = startup;
        });
    }
    Ok(started)
}

/// チケットを、この指示で実行役の順番待ちに入れる（図のノードではなく Belph が再開させる時。空きができ次第、同じ会話で続ける）
pub(crate) fn queue_resume(core: &Core, id: i64, instructions: &str) -> Result<()> {
    core.store.queue_work(id, PUSHED, instructions)?;
    core.store.add_event(id, "drive", &format!("実行役に渡す: {instructions}"))?;
    Ok(())
}

/// 実行役に、この指示でチケットの仕事をさせる（会話があれば続きから）。待っていた PR・Issue は見るのをやめる
fn work(core: &SharedCore, t: &Task, instructions: &str, watch_claimed: bool, starting: &std::sync::MutexGuard<'_, ()>) -> Result<()> {
    let id = t.id;
    if !watch_claimed && let Some(w) = core.store.get_watch(id)? {
        core.store.set_watch(id, None)?;
        core.store.add_event(id, "unblock", &format!("待っていた {} を見るのをやめて、実行役に渡した", w.url))?;
    }
    core.store.update_task(id, TaskPatch { needs: Some(String::new()), blocker: Some(String::new()), ..Default::default() })?;
    if t.executor == Executor::Desktop && t.session_id.is_some() {
        let text = if instructions.trim().is_empty() { prompts::worker_resume_prompt() } else { instructions.to_string() };
        desktop::delegate_in_background(core, id, desktop::Brief::Nudge(text))?;
    } else {
        orchestrator::start_queued(core, id, instructions.to_string(), starting)?;
    }
    refresh_drive_stats(core);
    Ok(())
}

// ---- チケットの操作 ----

/// チケットの操作のノード。動かしたチケットを返す
async fn task_action(core: &SharedCore, node: &Node, sw: Sw, items: &[Item]) -> Result<Vec<Item>> {
    // 自動実行が OFF ならチケットを動かさない
    if !sw.agent {
        return Ok(vec![]);
    }
    let op = node.select("op");
    if matches!(op.as_str(), "review" | "fix" | "close_review") {
        return pr_action(core, &op, items);
    }
    // GitHub の変化は、その変化を扱うチケットを動かす
    let mut tasks = Vec::new();
    for item in items {
        if let Some(t) = item.task.and_then(|id| core.store.get_task(id).ok().flatten())
            && !orchestrator::interrupted_limited_run(&t) {
            tasks.push((t, item));
        }
    }
    let mut moved = Vec::new();
    match op.as_str() {
        "instruct" => {
            // 実行役への指示を、流れてきた項目の値で埋めてチケットに付ける（動かすのは後ろの実行役）
            for (_, item) in &tasks {
                let mut item = (*item).clone();
                item.fields.insert(INSTRUCTIONS.into(), Value::from(fill(core, &node.text("instructions"), &item).trim()));
                moved.push(item);
            }
        }
        "retry" => {
            for (t, item) in &tasks {
                let error = item.fields.get("error").and_then(Value::as_str).unwrap_or("");
                retry(core, t.id, error, node.num("backoff_min") as i64, item.window_reset)?;
                moved.push((*item).clone());
            }
        }
        "hand_off" => {
            // 完了のチケットも人に回せる（結論を出して終わったレビューのチケットを、人の確認に回す）
            for (t, item) in &tasks {
                if t.status == TaskStatus::Dropped || core.runs.is_task_running(t.id) {
                    continue;
                }
                let message = fill(core, &node.text("message"), item);
                let message = message.trim();
                let question;
                let message = if message.is_empty() && item.fields.get("watch_failed") == Some(&Value::Bool(true)) {
                    let url = core.store.get_watch(t.id)?.map(|w| w.url).unwrap_or_default();
                    let reason = item.fields["watch_setback"].as_str().unwrap_or("監視条件が変わった");
                    question = format!("{reason}ため（{url}）、自動で進め方を決められませんでした。監視先の URL や再開条件を指定してください。");
                    &question
                } else if message.is_empty() && t.status == TaskStatus::Blocked {
                    let reason = t.blocker.as_deref().filter(|v| !v.trim().is_empty())
                        .or_else(|| (!t.status_line.trim().is_empty()).then_some(t.status_line.as_str()))
                        .unwrap_or("再開条件が分かりません");
                    question = format!("作業が止まっています。{}。再開できる条件や別の進め方を教えてください。", reason.trim().trim_end_matches('。'));
                    &question
                } else { message };
                let text = if message.is_empty() { format!("{}が人に回す", node.name()) } else { message.to_string() };
                core.store.add_event(t.id, "handoff", &text)?;
                if t.status != TaskStatus::NeedsYou || !message.is_empty() {
                    let needs = if message.is_empty() { t.needs.clone().unwrap_or_default() } else { message.to_string() };
                    // 障害の報告はそのまま判断材料になる。別の質問に以前の回答案は付けない。
                    let brief = if t.status == TaskStatus::Blocked && node.text("message").trim().is_empty() {
                        t.brief.clone().map(|mut b| {
                            b.choices.clear();
                            b
                        })
                    } else { None };
                    core.store.update_task(t.id, TaskPatch {
                        status: Some(TaskStatus::NeedsYou), needs: Some(needs.clone()), brief,
                        blocker: Some(String::new()), ..Default::default()
                    })?;
                    core.emit_tasks();
                    // 人に知らせる。チケットを付けずに出す（付けると出来事「チケットが要対応・ブロックになった」がまた図に流れる）
                    if t.status != TaskStatus::NeedsYou {
                        core.show_toast("needs_you", format!("#{} {needs}", t.id), Some(t.id));
                    }
                }
                moved.push((*item).clone());
            }
            refresh_drive_stats(core);
        }
        "set_status" => {
            let status = TaskStatus::parse(&node.select("status")).ok_or_else(|| anyhow!("{} の状態が不正です", node.name()))?;
            for (t, item) in &tasks {
                if core.runs.is_task_running(t.id) {
                    continue;
                }
                let message = fill(core, &node.text("message"), item);
                let line = (!message.trim().is_empty()).then(|| clip(message.trim(), 30));
                core.store.update_task(t.id, TaskPatch { status: Some(status), status_line: line, ..Default::default() })?;
                core.store.add_event(t.id, "progress", &format!("{}: {}に変えた", node.name(), status.as_str()))?;
                moved.push((*item).clone());
            }
            if !moved.is_empty() {
                core.emit_tasks();
            }
        }
        op => bail!("{} の操作が不正です: {op}", node.name()),
    }
    Ok(moved)
}

/// PR レビューの操作。次に実行役が作業するチケットを返す:
/// レビューさせる操作は新着にしたレビューのチケット、直させる操作は作った修正のチケット（Claude Desktop に頼んだ修正は、もう頼んであるので流さない）。
/// 後ろに実行役をつなぐと、そのチケットがそのまま順番待ちに入る
fn pr_action(core: &SharedCore, op: &str, items: &[Item]) -> Result<Vec<Item>> {
    let mut moved = Vec::new();
    let known = known_prs(core)?;
    for item in items {
        // 対象の PR: GitHub の変化ならその PR、チケットならレビュー・修正のチケットが扱う PR
        let task = item.task.and_then(|id| core.store.get_task(id).ok().flatten());
        let url = match item.fields.get("url").and_then(Value::as_str).filter(|u| gate::parse_pr_url(u).is_some()) {
            Some(u) => Some(u.to_string()),
            None => task.as_ref().and_then(gate::pr_url_of),
        };
        let Some(url) = url else { continue };
        let acted = match op {
            "review" => match known.as_ref().map(|m| m.get(&url)) {
                Some(Some(pr)) => gate::review(core, pr)?,
                // GitHub で見た時にはもう開いていなかった
                Some(None) => gate::close_pr(core, &url)?,
                None => None, // GitHub をまだ見ていない（PR の head が分からない）
            },
            "close_review" => gate::close_pr(core, &url)?,
            _ => match task.filter(is_review_task) {
                Some(t) => gate::fix(core, &t)?.filter(|fix| fix.executor == Executor::Background).map(|fix| fix.id),
                None => None,
            },
        };
        if let Some(id) = acted {
            moved.push(Item { task: Some(id), ..item.clone() });
        }
    }
    Ok(moved)
}

/// チケットに残す一言・実行役への指示の {{項目}} を、流れてきた項目の値に置き換える（選ぶ値は表示の文に、はい・いいえは文字に）
fn fill(core: &Core, template: &str, item: &Item) -> String {
    let mut out = template.to_string();
    for (key, v) in &item.fields {
        let pat = format!("{{{{{key}}}}}");
        if !out.contains(&pat) {
            continue;
        }
        let shown = match v {
            // 段階の名前は、そのチケットが踏む段階の並びが持つ
            Value::String(s) if key == "phase" => match crate::models::DevPhase::parse(s) {
                Some(p) => {
                    let task = item.task.and_then(|id| core.store.get_task(id).ok().flatten());
                    crate::phases::label_of(task.as_ref().map_or(&[], |t| t.stages()), p)
                }
                None => "段階なし".to_string(),
            },
            Value::String(s) => match workflow::item_field(key).map(|f| f.value) {
                Some(workflow::ValueType::Select { options }) => options.iter().find(|(o, _)| o == s).map_or(s.clone(), |(_, l)| l.to_string()),
                _ => s.clone(),
            },
            Value::Bool(b) => if *b { "はい" } else { "いいえ" }.to_string(),
            Value::Number(n) => n.to_string(),
            other => other.to_string(),
        };
        out = out.replace(&pat, &shown);
    }
    out
}

/// 推進役が扱ってよいチケットか（推進役の道具 push_task が確かめる）。実行中・終わった・PR レビュー・人が手で止めた・見張り中のチケットは扱わない
fn pushable(core: &Core, t: &Task) -> Result<bool> {
    let stopped = |t: &Task| t.status.is_closed() || core.runs.is_task_running(t.id);
    let manual = automation_paused(t);
    let waiting_for_ai = t.status == TaskStatus::Todo && t.executor == Executor::Background;
    if stopped(t) || is_review_task(t) || manual || t.status == TaskStatus::Running || waiting_for_ai {
        return Ok(false);
    }
    if t.status == TaskStatus::Blocked
        && let Some(w) = core.store.get_watch(t.id)?
        && (t.blocker.as_deref().is_some_and(|b| b.starts_with(gate::REVIEW_WAIT_PREFIX))
            || !core.store.get_automaton()?.watched.get(&w.url).is_some_and(|s| s.satisfies(w.until) || s.setback(w.until).is_some()))
    {
        return Ok(false); // トークンを使わずに見張っている（待っていたことが起きたら扱える）
    }
    if core.store.is_queued(t.id)? {
        return Ok(false); // 実行役に動かすと決まっている
    }
    // 人に回した後は、人の返事（前進）があるまで人のもの
    Ok(core.store.count_events_since_progress(t.id, "handoff", "")? == 0)
}

/// 一時的なエラーのやり直しの時刻を決める（間は backoff から2倍ずつ）。後ろの実行役は、その時刻まで動かさない
fn retry(core: &Core, id: i64, message: &str, backoff_min: i64, window_reset: Option<chrono::DateTime<chrono::Utc>>) -> Result<()> {
    let n = core.store.count_events_since_progress(id, "retry", "")?;
    let wait = backoff_min << n.min(16);
    // 使用率は再起動で消える。既定の待機時間と解除時刻の遅い方を予約自体に保存する。
    let backoff = chrono::Local::now() + chrono::Duration::minutes(wait);
    let (at, reason, blocker, status) = if let Some(reset) = window_reset {
        let at = backoff.max(reset.with_timezone(&chrono::Local));
        (at, format!("利用制限のため{}以降に再試行", at.format("%m/%d %H:%M")),
            "実行役の5時間枠を使い切りました".to_owned(), "実行役の利用制限で停止".to_owned())
    } else {
        (backoff, format!("{wait} 分後にやり直す"), format!("一時的なエラーのため、{wait}分後にやり直す"), format!("{wait}分後にやり直す"))
    };
    if !message.is_empty() {
        core.store.add_event(id, "error", message)?;
    }
    core.store.add_event(id, "retry", &format!("{reason}（{}回目）", n + 1))?;
    core.store.update_task(
        id,
        TaskPatch {
            retry_at: Some(at.to_rfc3339()),
            status: Some(TaskStatus::Blocked),
            blocker: Some(blocker),
            activity: Some(String::new()),
            status_line: Some(status),
            ..Default::default()
        },
    )?;
    refresh_drive_stats(core);
    core.emit_tasks();
    Ok(())
}

/// 推進役の道具: 止まったチケットを、推進役が書いた指示で実行役に動かす（同じ会話で続ける）。空き枠ができ次第動かす（同時実行の上限を守る）
pub async fn push_task(core: &SharedCore, id: i64, instructions: &str, executor: Option<Executor>) -> Result<Task> {
    let t = orchestrator::get_task(core, id)?;
    // 新着で AI が担当するチケットにも、最初の指示を渡せる
    let fresh = t.status == TaskStatus::Todo && t.executor == Executor::Background && !automation_paused(&t)
        && !is_review_task(&t) && !core.runs.is_task_running(id) && !core.store.is_queued(id)?;
    if (!fresh && !pushable(core, &t)?) || core.store.has_pending_approval(id)? {
        bail!("#{id} は推進役が再開させられる状態ではありません（実行中・完了・PR レビュー・手動で停止・人に回した後・実行役に渡し済みなど）");
    }
    let instructions = instructions.trim();
    if instructions.is_empty() {
        bail!("instructions が空です。止まった理由と次の一手を書いてください");
    }
    let executor = match executor {
        Some(e) if e != t.executor => Some(orchestrator::executor_for(core, e)?),
        _ => None,
    };
    if executor.unwrap_or(t.executor) == Executor::Human {
        bail!("#{id} は人の担当のままでは再開できません。AI でできる仕事なら executor=background にしてください");
    }
    let needs_plan = t.status == TaskStatus::Todo && t.plan.is_none();
    let worker = if needs_plan { PUSH_AFTER_PLAN } else { PUSHED };
    let push = crate::models::WorkPush { version: t.updated_at, worker, instructions: instructions.into() };
    let updated = core.store.update_task(id, TaskPatch {
        executor, status_line: (!needs_plan).then(|| "推進役: 実行役に渡す".into()), push_work: Some(push), ..Default::default()
    })?;
    if needs_plan {
        core.store.note_arrivals([id]);
    }
    refresh_drive_stats(core);
    core.emit_tasks();
    Ok(updated)
}

/// 推進役の道具: 人にしかできないことだけを人に回す
pub fn hand_off_task(core: &Core, id: i64, needs: &str, node: &str, mut brief: crate::models::ReportBrief) -> Result<Task> {
    let t = orchestrator::get_task(core, id)?;
    if t.status.is_closed() || t.status == TaskStatus::Running || core.runs.is_task_running(id)
        || automation_paused(&t)
        || core.store.pending_approvals()?.iter().any(|a| a.task_id == Some(id))
    {
        bail!("#{id} は実行中・終了・手動停止・承認待ちのため人に回せません");
    }
    let needs = needs.trim();
    if needs.is_empty() {
        bail!("needs が空です。人にしかできないことを具体的に書いてください");
    }
    let version = core.engine.lock().unwrap().assessing.get(node)
        .and_then(|tasks| tasks.get(&id)).cloned().unwrap_or(t.updated_at);
    // 同じ問いなら実行役が集めた材料を残す。別の問いに以前の回答案を使わない。
    let same = t.status == TaskStatus::NeedsYou && t.needs.as_deref().map(str::trim) == Some(needs);
    let report = if same && brief.evidence.is_none() && brief.next_step.is_none() && brief.choices.is_empty() {
        t.brief
    } else {
        if same && let Some(previous) = t.brief {
            brief.verification = previous.verification;
            brief.evidence = brief.evidence.or(previous.evidence);
            brief.next_step = brief.next_step.or(previous.next_step);
            if brief.choices.is_empty() {
                brief.choices = previous.choices;
            }
        }
        Some(brief)
    };
    let updated = core.store.update_task(
        id,
        TaskPatch {
            handoff_from: Some(version), brief: report,
            status: Some(TaskStatus::NeedsYou), needs: Some(needs.to_string()), blocker: Some(String::new()),
            ..Default::default()
        },
    )?;
    refresh_drive_stats(core);
    core.emit_tasks();
    core.toast("needs_you", format!("#{id} {needs}"), Some(id));
    Ok(updated)
}

/// 直近7日の推進の記録を画面に出す
pub(crate) fn refresh_drive_stats(core: &Core) {
    let since = (chrono::Local::now() - chrono::Duration::days(7)).fixed_offset().to_rfc3339();
    match core.store.drive_stats(&since) {
        Ok(stats) => {
            if core.engine.lock().unwrap().drive != stats {
                core.update_engine(|e| e.drive = stats);
            }
        }
        Err(e) => log::warn!("推進の記録を読めません: {e:#}"),
    }
}

/// 見張りの指定を読む（MCP の report / update_task から）。url と until は両方そろえる
pub fn parse_watch(url: Option<&str>, until: Option<&str>) -> Result<Option<Watch>> {
    let url = url.map(str::trim).filter(|s| !s.is_empty());
    let until = until.map(str::trim).filter(|s| !s.is_empty());
    match (url, until) {
        (None, None) => Ok(None),
        (Some(u), Some(w)) => {
            let url = normalize_watch_url(u).ok_or_else(|| anyhow!("watch_url は GitHub の PR か Issue の URL にしてください（受け取った値: {u}）"))?;
            let until = WatchUntil::parse(w).ok_or_else(|| anyhow!("watch_until は merged / closed / checks_passed のどれかです（受け取った値: {w}）"))?;
            if url.contains("/issues/") && until != WatchUntil::Closed {
                bail!("Issue を見張れるのは watch_until=closed だけです");
            }
            Ok(Some(Watch { url, until }))
        }
        _ => bail!("watch_url と watch_until は両方そろえて指定してください"),
    }
}

/// テストから図をたどる入口（gh・時計を使わずに、既定の図や保存した図のとおりに動かす）
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// 自分の open PR が prs だった体で、図の GitHub の変化のノード（github）から流す
    pub async fn see_prs(core: &SharedCore, prs: &[OpenPr]) {
        let mut obs = Observation::default();
        for p in prs {
            let status = PrStatus {
                title: p.title.clone(),
                number: p.number,
                repo: p.repo.clone(),
                name: p.name.clone(),
                head_sha: p.head_sha.clone(),
                ..Default::default()
            };
            obs.prs.insert(p.url.clone(), status);
        }
        let wf = engine_workflow(core).unwrap();
        let mut w = Walk::new(core, &wf, Sw::read(core).unwrap());
        w.observed(wf.node("github").unwrap(), "", obs).await.unwrap();
        w.finish();
    }

    /// PR のレビュー・修正が終わった出来事を流す（10秒ごとの刻みの PR レビューの分）。
    /// 修正の後に GitHub を見に行く線は、テストでは gh が無いので失敗してよい
    pub async fn pr_events(core: &SharedCore) {
        let wf = engine_workflow(core).unwrap();
        if let Err(e) = super::pr_events(core, &wf, Sw::read(core).unwrap()).await {
            assert!(format!("{e:#}").contains("GitHub を見られませんでした"), "{e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Executor, NewTask};
    use crate::state::testing::core_with_sink;

    fn pr(checks: &str) -> PrStatus {
        PrStatus {
            title: "直す".into(),
            number: 7,
            repo: "o/r".into(),
            name: "r".into(),
            head_sha: "aaa".into(),
            review: "REVIEW_REQUIRED".into(),
            checks: checks.into(),
            mergeable: "MERGEABLE".into(),
            ..Default::default()
        }
    }

    const PR_URL: &str = "https://github.com/o/r/pull/7";
    const ISSUE_URL: &str = "https://github.com/o/r/issues/3";

    fn obs_with(p: PrStatus) -> Observation {
        let mut o = Observation::default();
        o.prs.insert(PR_URL.into(), p);
        o
    }

    #[test]
    fn nothing_changed_wakes_nobody() {
        let o = obs_with(pr("SUCCESS"));
        assert!(diff(&o, &o.clone()).is_empty());
    }

    /// ハートビートの流れどおりに比べる（settle してから diff し、settle 済みを次の基準にする）
    fn beat_through(baseline: &Observation, now: Observation) -> (Vec<String>, Observation) {
        let settled = settle(baseline, now);
        (diff(baseline, &settled), settled)
    }

    #[test]
    fn pr_status_changes_are_reported_but_pending_results_are_not() {
        let before = obs_with(pr("SUCCESS"));
        // 自分の push は push として伝える。CI の実行中・mergeable の計算中は伝えない
        let mut pushed = pr("PENDING");
        pushed.head_sha = "bbb".into();
        pushed.mergeable = "UNKNOWN".into();
        let (c, base) = beat_through(&before, obs_with(pushed.clone()));
        assert_eq!(c, ["PR o/r#7「直す」 に新しい push（head bbb）"]);
        // 結果が元に戻っただけなら、次のハートビートでも伝えない（基準に結果待ちの値が入ると起きる）
        let mut back = pushed.clone();
        back.checks = "SUCCESS".into();
        back.mergeable = "MERGEABLE".into();
        let (c, base) = beat_through(&base, obs_with(back));
        assert!(c.is_empty(), "{c:?}");
        // CI が登録される前（statusCheckRollup が null）も結果待ち
        let mut unregistered = pushed.clone();
        unregistered.checks = String::new();
        let (c, _) = beat_through(&base, obs_with(unregistered));
        assert!(c.is_empty(), "{c:?}");
        // 結果が変われば伝える
        let mut failed = pushed;
        failed.checks = "FAILURE".into();
        failed.mergeable = "CONFLICTING".into();
        failed.review = "CHANGES_REQUESTED".into();
        failed.others_at = "2026-12-16T01:00:00Z".into();
        let (c, _) = beat_through(&base, obs_with(failed));
        assert_eq!(
            c,
            [
                "PR o/r#7「直す」 のレビュー: REVIEW_REQUIRED → CHANGES_REQUESTED",
                "PR o/r#7「直す」 の CI: SUCCESS → FAILURE",
                "PR o/r#7「直す」 のマージ可否: MERGEABLE → CONFLICTING",
                &format!("PR o/r#7「直す」 に自分以外から新しいコメント・レビュー（{PR_URL}）"),
            ]
        );
    }

    #[test]
    fn a_new_prs_first_ci_result_wakes_only_when_it_fails() {
        // 新しい PR は前回の結果が無いので、結果待ちのまま基準に入る
        let base = obs_with(pr("PENDING"));
        assert!(beat_through(&base, obs_with(pr("SUCCESS"))).0.is_empty(), "通っただけでは起こさない");
        assert_eq!(beat_through(&base, obs_with(pr("FAILURE"))).0, ["PR o/r#7「直す」 の CI: PENDING → FAILURE"]);
        let mut unknown = pr("SUCCESS");
        unknown.mergeable = "UNKNOWN".into();
        let mut conflict = unknown.clone();
        conflict.mergeable = "CONFLICTING".into();
        assert_eq!(beat_through(&obs_with(unknown), obs_with(conflict)).0, ["PR o/r#7「直す」 のマージ可否: UNKNOWN → CONFLICTING"]);
    }

    #[test]
    fn a_new_pr_and_a_merged_or_closed_one_are_changes() {
        let none = Observation::default();
        assert_eq!(diff(&none, &obs_with(pr("SUCCESS"))), ["PR o/r#7「直す」 が出た（head aaa）"]);
        let c = diff(&obs_with(pr("SUCCESS")), &none);
        assert_eq!(c, [format!("PR o/r#7「直す」 がマージかクローズされた（{PR_URL}）")]);
    }

    #[test]
    fn assignment_changes_are_reported_by_issue_and_by_count() {
        let mut before = Observation::default();
        before.assigned.insert("u1".into(), IssueRef { label: "o/r#1".into(), title: "古い".into() });
        before.assigned_count = 1;
        let mut after = Observation::default();
        after.assigned.insert("u2".into(), IssueRef { label: "o/r#2".into(), title: "新しい".into() });
        after.assigned_count = 1;
        // 数が同じでも入れ替われば伝える
        assert_eq!(
            diff(&before, &after),
            ["新しくアサインされた Issue o/r#2「新しい」（u2）", "アサインが外れたかクローズされた Issue o/r#1「古い」（u1）"]
        );
        // 一覧（先頭100件）に出ない分は数で伝える
        let mut more = before.clone();
        more.assigned_count = 150;
        assert_eq!(diff(&before, &more), ["アサインされた open Issue の数: 1 → 150"]);
    }

    #[test]
    fn held_issue_changes_are_reported_only_for_issues_seen_before() {
        let held = |state: &str, others_at: &str| {
            let mut o = Observation::default();
            let st = IssueStatus { label: "o/r#3".into(), task_id: 12, state: state.into(), others_at: others_at.into() };
            o.held.insert(ISSUE_URL.into(), st);
            o
        };
        assert!(diff(&Observation::default(), &held("OPEN", "")).is_empty(), "チケットができただけ");
        assert!(diff(&held("OPEN", ""), &Observation::default()).is_empty(), "チケットが閉じただけ");
        assert_eq!(
            diff(&held("OPEN", "2026-12-15T00:00:00Z"), &held("CLOSED", "2026-12-16T00:00:00Z")),
            [
                format!("チケット #12 の Issue o/r#3 が OPEN → CLOSED（{ISSUE_URL}）"),
                format!("チケット #12 の Issue o/r#3 に自分以外から新しいコメント（{ISSUE_URL}）"),
            ]
        );
    }

    #[test]
    fn advanced_beat_is_due_an_hour_after_the_last_wake() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-16T10:00:00+09:00").unwrap();
        assert!(minutes_passed(None, now, 60));
        assert!(minutes_passed(Some("壊れた値"), now, 60));
        assert!(!minutes_passed(Some("2026-12-16T09:30:00+09:00"), now, 60));
        assert!(minutes_passed(Some("2026-12-16T09:00:00+09:00"), now, 60));
        // タイムゾーンが違っても時刻で比べる（00:30Z = 09:30 JST）
        assert!(!minutes_passed(Some("2026-12-16T00:30:00Z"), now, 60));
    }

    #[test]
    fn held_issues_come_from_open_tasks_with_issue_urls_only() {
        let (core, _) = core_with_sink();
        let mk = |title: &str, url: &str| {
            core.store.create_task(NewTask { title: title.into(), source_url: Some(url.into()), ..Default::default() }).unwrap()
        };
        let a = mk("Issue", "https://github.com/o/r/issues/3#issuecomment-1");
        mk("同じ Issue", "https://github.com/o/r/issues/3");
        mk("PR", PR_URL);
        mk("Slack", "https://x.slack.com/archives/C1/p1");
        mk("怪しい owner", "https://github.com/-o/r/issues/4");
        mk("怪しい番号", "https://github.com/o/r/issues/4x");
        mk("Int に収まらない番号", "https://github.com/o/r/issues/99999999999");
        let done = mk("閉じた", "https://github.com/o/r/issues/5");
        core.store.update_task(done.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        let held = held_issues(&core.store.list_tasks(None, true).unwrap());
        assert_eq!(
            held,
            [HeldIssue { url: ISSUE_URL.into(), owner: "o".into(), name: "r".into(), number: 3, task_id: a.id }]
        );
    }

    #[test]
    fn gh_receives_held_issues_as_variables_not_query_text() {
        let held = [HeldIssue { url: ISSUE_URL.into(), owner: "o".into(), name: "r.js".into(), number: 3, task_id: 1 }];
        let args = gh_args(&held, &[]);
        let q = args[3].as_str();
        assert!(q.contains("$o0: String!, $n0: String!, $i0: Int!") && q.contains("h0: repository(owner: $o0, name: $n0)"), "{q}");
        assert!(!q.contains("r.js"), "値は問い合わせ文に入れない");
        assert!(args.windows(2).any(|w| w == ["-f", "n0=r.js"]));
        assert!(args.windows(2).any(|w| w == ["-F", "i0=3"]));
        assert!(args.windows(2).any(|w| w == ["-f", "prs=is:pr is:open author:@me archived:false"]));
    }

    #[test]
    fn parse_reads_prs_assignments_and_held_issues() {
        // 自分（me）の書き込みは数えず、自分以外の最新の時刻だけを見る
        let json = r#"{"data":{
          "viewer":{"login":"me"},
          "prs":{"nodes":[
            {"url":"https://github.com/o/r/pull/7","title":"直す","number":7,"headRefOid":"abc",
             "reviewDecision":"APPROVED","mergeable":"MERGEABLE","repository":{"name":"r","nameWithOwner":"o/r"},
             "comments":{"nodes":[{"createdAt":"2026-12-15T01:00:00Z","author":{"login":"rev"}},{"createdAt":"2026-12-16T09:00:00Z","author":{"login":"me"}}]},
             "reviews":{"nodes":[{"createdAt":"2026-12-15T02:00:00Z","author":{"login":"rev"}},{"createdAt":"2026-12-15T03:00:00Z","author":null}]},
             "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}},
            {"url":"https://github.com/o/r/pull/8","title":"CI 無し","number":8,"headRefOid":"def",
             "reviewDecision":null,"mergeable":"UNKNOWN","repository":{"name":"r","nameWithOwner":"o/r"},
             "comments":{"nodes":[]},"reviews":{"nodes":[]},"commits":{"nodes":[{"commit":{"statusCheckRollup":null}}]}},
            {}
          ]},
          "assigned":{"issueCount":1,"nodes":[{"url":"https://github.com/o/r/issues/9","title":"任された","number":9,"repository":{"nameWithOwner":"o/r"}}]},
          "h0":{"issue":{"state":"CLOSED","comments":{"nodes":[{"createdAt":"2026-12-14T00:00:00Z","author":{"login":"pm"}}]}}},
          "h1":null,
          "h2":null
        },"errors":[
          {"type":"NOT_FOUND","path":["h1"],"message":"Could not resolve to a Repository"},
          {"type":"FORBIDDEN","path":["h2"],"message":"Resource protected by organization SAML enforcement"}
        ]}"#;
        let held = [
            HeldIssue { url: ISSUE_URL.into(), owner: "o".into(), name: "r".into(), number: 3, task_id: 5 },
            HeldIssue { url: "https://github.com/o/gone/issues/1".into(), owner: "o".into(), name: "gone".into(), number: 1, task_id: 6 },
            HeldIssue { url: "https://github.com/sso/x/issues/2".into(), owner: "sso".into(), name: "x".into(), number: 2, task_id: 7 },
        ];
        let o = parse_observation(json, &held, &[]).unwrap();
        assert_eq!(o.prs.len(), 2);
        let p = &o.prs[PR_URL];
        assert_eq!((p.checks.as_str(), p.review.as_str(), p.head_sha.as_str()), ("SUCCESS", "APPROVED", "abc"));
        assert_eq!(p.others_at, "2026-12-15T02:00:00Z", "自分の書き込み・書き手不明は数えない");
        let p8 = &o.prs["https://github.com/o/r/pull/8"];
        assert_eq!((p8.checks.as_str(), p8.review.as_str(), p8.others_at.as_str()), ("", "", ""));
        assert_eq!(o.assigned_count, 1);
        assert_eq!(o.assigned["https://github.com/o/r/issues/9"], IssueRef { label: "o/r#9".into(), title: "任された".into() });
        let issue = IssueStatus { label: "o/r#3".into(), task_id: 5, state: "CLOSED".into(), others_at: "2026-12-14T00:00:00Z".into() };
        assert_eq!(o.held[ISSUE_URL], issue);
        assert_eq!(o.held["https://github.com/o/gone/issues/1"].state, "NOT_FOUND");
        // 権限が無くて見られない Issue は外す（1件のエラーで PR レビューの同期まで止まる）
        assert!(!o.held.contains_key("https://github.com/sso/x/issues/2"));
        // PR レビューに渡す形
        let open = open_prs(&o);
        assert_eq!(open[0], OpenPr { url: PR_URL.into(), title: "直す".into(), number: 7, repo: "o/r".into(), name: "r".into(), head_sha: "abc".into() });
    }

    #[test]
    fn parse_fails_on_errors_other_than_a_missing_held_issue() {
        let err = parse_observation(r#"{"errors":[{"message":"Bad credentials"}]}"#, &[], &[]).unwrap_err();
        assert!(err.to_string().contains("Bad credentials"), "{err}");
        let prs_failed = r#"{"data":{"prs":null},"errors":[{"type":"FORBIDDEN","path":["prs"],"message":"x"}]}"#;
        assert!(parse_observation(prs_failed, &[], &[]).is_err(), "PR の一覧のエラーは失敗にする");
        assert!(parse_observation(r#"{"data":{"prs":{"nodes":[]}}}"#, &[], &[]).is_err(), "アサインの一覧が無い");
    }

    #[test]
    fn worker_claim_rejects_a_replaced_deferred_cancelled_or_stale_job() {
        let (core, _) = core_with_sink();
        let t = stuck(&core, "入荷", TaskStatus::Blocked, Executor::Background);
        let store = &core.store;
        let next = || store.queued_work().unwrap().pop().unwrap();
        store.queue_work(t.id, PUSHED, "全商品").unwrap();
        let old = next();
        store.queue_work(t.id, PUSHED, "書籍だけ").unwrap();
        assert!(!store.take_queued_work(&old).unwrap());
        let revised = next();
        assert_eq!(revised.instructions, "書籍だけ");
        store.set_not_before(t.id, Some("2030-01-01T00:00:00Z".into())).unwrap();
        assert!(!store.take_queued_work(&revised).unwrap());
        let deferred = next();
        store.unqueue_work(t.id).unwrap();
        assert!(!store.take_queued_work(&deferred).unwrap());
        store.queue_work(t.id, PUSHED, "書籍だけ").unwrap();
        let old = next();
        store.update_task(t.id, TaskPatch { status_line: Some("変更あり".into()), ..Default::default() }).unwrap();
        assert!(!store.take_queued_work(&old).unwrap());
        let current = next();
        assert!(store.take_queued_work(&current).unwrap());
        assert!(!store.take_queued_work(&current).unwrap());
    }

    fn recording_agent(home: &std::path::Path) -> SharedCore {
        use crate::{env::ClaudeEnv, events::RecordingSink, store::Store};
        use std::sync::Arc;
        let exe = home.join(format!("worker{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(home.join("worker.rs"), r##"
            fn main() {
                use std::io::Write;
                let mut log = std::fs::OpenOptions::new().create(true).append(true).open("received").unwrap();
                writeln!(log, "{}", std::env::args().last().unwrap()).unwrap();
                drop(log);
                for _ in 0..500 {
                    if std::path::Path::new("finish").is_file() {
                        println!("{}", r#"{"type":"result","subtype":"success","is_error":false,"result":"ok"}"#);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        "##).unwrap();
        assert!(std::process::Command::new("rustc").current_dir(home)
            .args(["worker.rs", "-o"]).arg(&exe).status().unwrap().success());
        let env = ClaudeEnv { claude_path: Some(exe), home: home.into(), ..ClaudeEnv::for_tests() };
        let core = Core::new(Store::open_in_memory().unwrap(), Arc::new(RecordingSink::default()), env, home.into());
        core.mcp.set(crate::mcp::McpEndpoint { port: 1 }).ok().unwrap();
        agent_on(&core);
        core
    }

    #[tokio::test]
    #[ignore = "rustc で実行役の代役を一時ディレクトリにビルドする"]
    async fn restored_workspace_delivers_the_queued_instruction_once() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let core = recording_agent(home);
        let t = stuck(&core, "注文", TaskStatus::Running, Executor::Background);
        core.store.queue_instruction(t.id, "対象は西側の棚").unwrap();
        core.store.queue_instruction(t.id, "東側も集計").unwrap();
        core.store.update_task(t.id, TaskPatch {status:Some(TaskStatus::Blocked), interrupted:true, ..Default::default()}).unwrap();
        let cwd = home.join("shop");
        core.store.update_task(t.id, TaskPatch { cwd: Some(cwd.to_string_lossy().into_owned()), ..Default::default() }).unwrap();
        core.store.queue_work(t.id, PUSHED, "書籍の在庫だけ確認").unwrap();
        let wf = engine_workflow(&core).unwrap();
        let sw = Sw::read(&core).unwrap();
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        assert!(core.store.is_queued(t.id).unwrap());
        let q = core.store.board_cards().unwrap().pop().unwrap().instruction_queue;
        assert_eq!(q.len(),2);
        core.store.edit_instruction(t.id,q[0].id,0,"retry_instruction","対象は北側の棚").unwrap();
        core.store.withdraw_instruction(t.id,q[1].id).unwrap();
        assert!(core.store.is_queued(t.id).unwrap());
        std::fs::create_dir(&cwd).unwrap();
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 1);
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        assert!(!core.store.is_queued(t.id).unwrap());
        assert!(core.engine.lock().unwrap().worker_waits.is_empty());
        let prompt = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(text) = std::fs::read_to_string(cwd.join("received")) && !text.is_empty() {
                    break text;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await;
        orchestrator::stop_task(&core, t.id, None).await.unwrap();
        let prompt = prompt.unwrap();
        assert_eq!(prompt.matches("書籍の在庫だけ確認").count(), 1);
        assert_eq!(prompt.matches("対象は北側の棚").count(), 1);
        assert!(!prompt.contains("対象は西側の棚"));
        assert!(!prompt.contains("東側も集計"));
    }

    #[tokio::test]
    async fn missing_workspace_and_pstack_preserve_the_job_until_ready() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), "");
        core.mcp.set(crate::mcp::McpEndpoint { port: 1 }).ok().unwrap();
        agent_on(&core);
        core.store.update_settings(crate::models::SettingsPatch {
            pstack: Some(true), max_parallel: Some(1), ..Default::default()
        }).unwrap();
        // 枠を埋めておく。前提条件が整った後も実際のプロセスは起こさない。
        let run = core.runs.try_register_task(999, runner::RunControl::new()).unwrap();
        let t = stuck(&core, "入荷", TaskStatus::Blocked, Executor::Background);
        let cwd = dir.path().join("shop");
        core.store.update_task(t.id, TaskPatch { cwd: Some(cwd.to_string_lossy().into_owned()), ..Default::default() }).unwrap();
        let watch = Watch { url: PR_URL.into(), until: WatchUntil::Merged };
        core.store.set_watch(t.id, Some(&watch)).unwrap();
        core.store.queue_work(t.id, PUSHED, "書籍だけ").unwrap();
        core.store.set_not_before(t.id, Some("2020-01-01T00:00:00Z".into())).unwrap();
        let queued = core.store.queued_work().unwrap();
        let wf = engine_workflow(&core).unwrap();
        let sw = Sw::read(&core).unwrap();
        let root = dir.path().join("plugin");
        let mode = root.join("skills/poteto-mode");
        for expected in ["作業ディレクトリ", "pstack", "SKILL.md", "worker.md", "同時実行の上限"] {
            assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
            let reason = core.engine.lock().unwrap().worker_waits[&t.id].clone();
            assert!(reason.contains(expected), "{reason}");
            let startup = core.engine.lock().unwrap().startup_waits.get(&t.id).cloned();
            use crate::models::StartupCause;
            assert_eq!(startup.as_ref().map(|s| s.cause), match expected {
                "作業ディレクトリ" => Some(StartupCause::Workspace),
                "pstack" | "SKILL.md" | "worker.md" => Some(StartupCause::Pstack),
                _ => None,
            });
            if let Some(wait) = startup {
                assert_eq!(wait.updated_at, queued[0].task_updated_at);
                assert_eq!(serde_json::to_value(&wait).unwrap()["updatedAt"], queued[0].task_updated_at);
            }
            assert_eq!(core.store.queued_work().unwrap(), queued);
            assert_eq!(core.store.get_watch(t.id).unwrap().unwrap().url, PR_URL);
            assert_eq!(core.store.get_task(t.id).unwrap().unwrap().blocker, t.blocker);
            if expected == "作業ディレクトリ" {
                std::fs::create_dir_all(&cwd).unwrap();
            } else if expected == "pstack" {
                std::fs::create_dir_all(&mode).unwrap();
                std::fs::write(mode.join("SKILL.md"), "  ").unwrap();
                let plugins = dir.path().join(".claude/plugins");
                std::fs::create_dir_all(&plugins).unwrap();
                let installed = json!({"plugins":{"pstack@cursor-plugins":[{"installPath":root}]}});
                std::fs::write(plugins.join("installed_plugins.json"), installed.to_string()).unwrap();
            } else if expected == "SKILL.md" {
                std::fs::write(mode.join("SKILL.md"), "手順").unwrap();
                // worker.md を含まない旧版は利用できる。
                assert!(orchestrator::poteto_mode_for(&core, &t).unwrap().is_some());
                std::fs::write(mode.join("worker.md"), vec![b'a'; 128 * 1024 + 1]).unwrap();
            } else if expected == "worker.md" {
                std::fs::write(mode.join("worker.md"), "実行手順").unwrap();
            }
        }
        core.runs.unregister_task(999, run);
        orchestrator::stop_task(&core, t.id, None).await.unwrap();
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        assert!(core.engine.lock().unwrap().worker_waits.is_empty());
        assert!(core.engine.lock().unwrap().startup_waits.is_empty());
        assert!(!core.store.is_queued(t.id).unwrap());
    }

    #[tokio::test]
    async fn stop_clears_watch_and_rejects_stale_automatic_work() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let t = stuck(&core, "待つ", TaskStatus::Blocked, Executor::Background);
        core.store.set_watch(t.id, Some(&Watch { url: PR_URL.into(), until: WatchUntil::Merged })).unwrap();
        orchestrator::stop_task(&core, t.id, None).await.unwrap();
        assert!(core.store.get_watch(t.id).unwrap().is_none());
        core.store.queue_work(t.id, "worker", "進めて").unwrap();
        let wf = engine_workflow(&core).unwrap();
        assert_eq!(flush_workers(&core, &wf, Sw::read(&core).unwrap()).await.unwrap(), 0);
        assert!(core.store.queued_work().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_worker_queue_drops_what_can_no_longer_be_worked_and_keeps_what_must_wait() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let wf = engine_workflow(&core).unwrap();
        let sw = Sw::read(&core).unwrap();
        let session = |t: Task| core.store.update_task(t.id, TaskPatch { session_id: Some("s".into()), ..Default::default() }).unwrap();
        let due = session(stuck(&core, "すぐ", TaskStatus::Blocked, Executor::Desktop));
        let later = session(stuck(&core, "待つ", TaskStatus::Blocked, Executor::Desktop));
        let done = stuck(&core, "終わった", TaskStatus::Done, Executor::Background);
        let human = stuck(&core, "人", TaskStatus::Blocked, Executor::Human);
        let gone = stuck(&core, "図から外れた", TaskStatus::Blocked, Executor::Background);
        let local = stuck(&core, "このマシン", TaskStatus::Blocked, Executor::Background);
        for (t, w) in [(&due, "fix_it"), (&later, "retry_work"), (&done, "fix_it"), (&human, "push"), (&gone, "removed"), (&local, "fix_it")] {
            core.store.queue_work(t.id, w, "直して").unwrap();
        }
        core.store.set_not_before(later.id, Some((chrono::Local::now() + chrono::Duration::minutes(5)).fixed_offset().to_rfc3339())).unwrap();
        // Claude Desktop の会話は枠を使わずにすぐ促す。claude が無いので、このマシンの実行役は空きを待つ
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 1);
        assert_eq!(queued_work(&core), vec![(later.id, "retry_work".to_string()), (local.id, "fix_it".to_string())]);
        assert_eq!(core.store.get_task(due.id).unwrap().unwrap().blocker, None, "渡したチケットのブロックは解く");
        // スイッチが OFF なら動かさない
        core.store.queue_work(due.id, "fix_it", "直して").unwrap();
        assert_eq!(flush_workers(&core, &wf, Sw { agent: false, autopilot: false }).await.unwrap(), 0);
    }

    // ---- 図をたどる ----

    #[tokio::test]
    async fn the_stages_node_adds_the_current_stage_and_what_is_left_to_resumed_work() {
        use crate::models::{CheckResult, DevPhase};
        let (core, _) = core_with_sink();
        let res = |id: &str, status| CheckResult { id: id.into(), title: id.into(), status, checked: "見た".into(), evidence: "根拠".into(), fix: "e2e を直す".into() };
        let t = core.store.create_task(NewTask { title: "通知".into(), phase: Some(DevPhase::Qa), ..Default::default() }).unwrap();
        // 受け入れ要件を確かめていない段階は、全項目が残りとして出る
        let brief = stage_brief(&core, &t).unwrap().unwrap();
        assert!(brief.starts_with("今の段階は「QA」（この仕事が踏む 6 段階の 5 番目）。") && brief.contains("（まだ確かめていない）"), "{brief}");
        // 保存してある結果のうち、ok の項目は残りから外れ、要修正は直すことと一緒に出る
        let items: Vec<String> = phases::acceptance_for(t.stages(), DevPhase::Qa, None).iter().map(|i| i.id.clone()).collect();
        assert!(items.len() >= 2, "{items:?}");
        core.store.save_task_checks(t.id, DevPhase::Qa, &[res(&items[0], CheckStatus::Ok), res(&items[1], CheckStatus::Ng)]).unwrap();
        let brief = stage_brief(&core, &t).unwrap().unwrap();
        assert!(!brief.contains(&format!("- qa:{} ", items[0])) && brief.contains(&format!("- qa:{} ", items[1])) && brief.contains("（前回は要修正: e2e を直す）"), "{brief}");
        assert!(brief.contains(&format!("受け入れ要件 {} 項目のうち、残りは {} 項目", items.len(), items.len() - 1)), "{brief}");
        // 段階の無いチケット・PR のレビューのチケットには添えない
        let plain = core.store.create_task(NewTask { title: "調査".into(), ..Default::default() }).unwrap();
        assert_eq!(stage_brief(&core, &plain).unwrap(), None);
        let gate = core.store.create_task(NewTask { title: "レビュー".into(), source: Some(gate::SOURCE_GATE.into()), phase: Some(DevPhase::Review), ..Default::default() }).unwrap();
        assert_eq!(stage_brief(&core, &gate).unwrap(), None);
        // 既定の図では実行役の前に「開発の段階」があり、外す（無効にする）と添えない
        let mut wf = workflow::default_workflow();
        assert_eq!(upstream(&wf, "worker", NodeKind::Stages).iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["stages"]);
        node_mut(&mut wf, "stages").enabled = false;
        assert!(upstream(&wf, "worker", NodeKind::Stages).is_empty());
    }

    #[tokio::test]
    async fn worker_resumes_after_rate_reset_without_a_new_provider_event() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let task = stuck(&core, "待つ", TaskStatus::Blocked, Executor::Desktop);
        core.store.update_task(task.id, TaskPatch { session_id: Some("s".into()), ..Default::default() }).unwrap();
        core.store.queue_work(task.id, "worker", "進めて").unwrap();
        let wf = engine_workflow(&core).unwrap();
        let sw = Sw::read(&core).unwrap();
        let expiry = chrono::Utc::now().timestamp() + 600;
        let provider = core.store.get_settings().unwrap().agent_provider;
        runner::update_rate_limit(&core, provider, 0.99, Some(expiry * 1000));
        runner::expire_rate_limit(&core, expiry - 1);
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        assert!(core.engine.lock().unwrap().worker_waits[&task.id].contains("99%"));
        runner::expire_rate_limit(&core, expiry);
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 1);
        assert!(core.engine.lock().unwrap().worker_waits.is_empty());
        runner::update_rate_limit(&core, provider, 1.0, None);
        assert!(core.engine.lock().unwrap().rate_limit_expires_at.is_some());
        runner::expire_rate_limit(&core, expiry + 5 * 3600);
        assert_eq!(core.engine.lock().unwrap().rate_limit_utilization, None);
    }

    #[tokio::test]
    async fn preparing_a_workspace_does_not_consume_a_queued_instruction() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let sw = Sw::read(&core).unwrap();
        let t = stuck(&core, "注文を調べる", TaskStatus::Blocked, Executor::Desktop);
        core.store.update_task(t.id, TaskPatch { session_id: Some("s".into()), ..Default::default() }).unwrap();
        core.store.queue_work(t.id,"worker","入荷を確認").unwrap();
        let wf = engine_workflow(&core).unwrap();
        let start = core.runs.start_lock(t.id);
        // 別スレッドで作成中に自動運転の時刻が来た。
        let (send, ready) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let owner = std::thread::spawn(move || {
            let _starting = start.lock().unwrap();
            send.send(()).unwrap();
            let _ = wait.recv();
        });
        ready.recv().unwrap();
        assert!(!core.runs.is_task_running(t.id));
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        assert_eq!(queued_work(&core),vec![(t.id,"worker".to_string())]);
        release.send(()).unwrap();
        owner.join().unwrap();
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 1);
        assert!(queued_work(&core).is_empty());
    }

    #[tokio::test]
    async fn the_gate_before_the_worker_holds_tasks_until_its_conditions_hold() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let sw = Sw::read(&core).unwrap();
        // Claude Desktop の会話があるチケット（claude が無くても、すぐ促せる）
        let t = stuck(&core, "待つ", TaskStatus::Blocked, Executor::Desktop);
        core.store.update_task(t.id, TaskPatch { session_id: Some("s".into()), ..Default::default() }).unwrap();
        let gate = |core: &Core, config: Value| {
            let mut wf = workflow::default_workflow();
            node_mut(&mut wf, "ready").config = config.as_object().unwrap().clone();
            core.store.set_workflow(Some(&workflow::validate(wf).unwrap())).unwrap();
            engine_workflow(core).unwrap()
        };
        core.store.queue_work(t.id, "worker", "直して").unwrap();
        // 足したルールを満たすまで、順番待ちのまま
        let wf = gate(&core, json!({ "rules": [{ "field": "title", "op": "contains", "value": "急ぎ" }] }));
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        assert_eq!(queued_work(&core), vec![(t.id, "worker".to_string())]);
        assert!(core.engine.lock().unwrap().worker_waits[&t.id].contains("条件待ち"));
        // 5時間枠の使用率が、遂行の条件で決めた値以上の間も待つ（実行役の上限 95% より手前で止められる）
        core.update_engine(|e| e.rate_limit_utilization = Some(0.7));
        let wf = gate(&core, json!({ "rate_ceiling": 60 }));
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        // 上限は遂行の条件の値だけで決まる（後ろの実行役の上限 95% は使わない）
        core.update_engine(|e| e.rate_limit_utilization = Some(0.97));
        let wf = gate(&core, json!({ "rate_ceiling": 100 }));
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 1);
        core.update_engine(|e| e.rate_limit_utilization = Some(0.7));
        assert_eq!(queued_work(&core), vec![]);
        // 昔の実行役の id（今は指示を決める部品）が入れたチケットは、捨てずに図の実行役が引き受ける。推進役が入れたチケットも同じ条件で待つ
        // （前のチケットは Claude Desktop へ依頼を送っている最中なので、別のチケットで確かめる）
        let t = stuck(&core, "引き継ぐ", TaskStatus::Blocked, Executor::Desktop);
        core.store.update_task(t.id, TaskPatch { session_id: Some("s2".into()), ..Default::default() }).unwrap();
        core.store.queue_work(t.id, "fix_it", "直して").unwrap();
        let wf = gate(&core, json!({ "rate_ceiling": 60 }));
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        assert_eq!(queued_work(&core), vec![(t.id, "fix_it".to_string())]);
        core.store.unqueue_work(t.id).unwrap();
        core.store.queue_work(t.id, PUSHED, "直して").unwrap();
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        let wf = gate(&core, json!({}));
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 1);
    }

    fn agent_on(core: &Core) {
        core.store
            .update_settings(crate::models::SettingsPatch { onboarding_done: Some(true), autopilot: Some(true), ..Default::default() })
            .unwrap();
    }

    fn stuck(core: &Core, title: &str, status: TaskStatus, executor: Executor) -> Task {
        // 段階を踏まないと決まっているチケット（計画役を通らない）
        let t = core.store.create_task(NewTask { title: title.into(), executor: Some(executor), plan: Some(vec![]), ..Default::default() }).unwrap();
        let patch = TaskPatch {
            status: Some(status),
            needs: (status == TaskStatus::NeedsYou).then(|| "結果を確認してください".into()),
            blocker: (status == TaskStatus::Blocked).then(|| "api#1 のマージ待ち".into()),
            ..Default::default()
        };
        core.store.update_task(t.id, patch).unwrap()
    }

    /// AI エージェント node にたまったチケット（id, 渡す理由）
    /// 実行役の順番待ち（チケットと、動かすと決めたノード）
    fn queued_work(core: &Core) -> Vec<(i64, String)> {
        core.store.queued_work().unwrap().into_iter().map(|w| (w.task_id, w.worker)).collect()
    }

    fn instructions(core: &Core, id: i64) -> String {
        core.store.queued_work().unwrap().into_iter().find(|w| w.task_id == id).map(|w| w.instructions).unwrap_or_default()
    }

    fn queued(core: &Core, node: &str) -> Vec<(i64, String)> {
        core.agent_queue.lock().unwrap().get(node).map(|q| q.iter().filter_map(|i| Some((i.task?, i.note.clone()))).collect()).unwrap_or_default()
    }

    /// AI エージェント node にたまった GitHub の変化
    fn queued_changes(core: &Core, node: &str) -> Vec<String> {
        core.agent_queue
            .lock()
            .unwrap()
            .get(node)
            .map(|q| q.iter().filter_map(|i| i.fields.get("text").and_then(Value::as_str).map(str::to_string)).collect())
            .unwrap_or_default()
    }

    fn save(core: &Core, f: impl FnOnce(&mut Workflow)) {
        // 平らに展開した既定の図を組み替える（ファンクションの境を気にせずに線を足せる。昔の保存と同じ形）
        let mut wf = workflow::default_workflow().flatten().unwrap();
        f(&mut wf);
        core.store.set_workflow(Some(&workflow::validate(wf).unwrap())).unwrap();
    }

    fn remove(wf: &mut Workflow, id: &str) {
        wf.nodes.retain(|n| n.id != id);
        wf.edges.retain(|e| e.from != id && e.to != id);
    }

    fn node_mut<'a>(wf: &'a mut Workflow, id: &str) -> &'a mut Node {
        wf.nodes.iter_mut().find(|n| n.id == id).unwrap()
    }

    fn rules(node: &mut Node, rules: Value) {
        node.config.insert("rules".into(), rules);
    }

    /// 今の図の5分ごとのきっかけを、GitHub を obs と見た体で流す（GitHub の変化・ブロックのチケット）
    async fn beat(core: &SharedCore, obs: Observation) {
        let wf = engine_workflow(core).unwrap();
        let mut w = Walk::new(core, &wf, Sw::read(core).unwrap());
        if let Some(g) = wf.node("github") {
            w.observed(g, &wf.node("every_5min").unwrap().text("note"), obs).await.unwrap();
        }
        if let Some(b) = wf.node("blocked") {
            w.step(b, "in", Batch::tick(String::new(), false)).await.unwrap();
        }
        w.finish();
    }

    #[tokio::test]
    async fn github_changes_reach_the_collector_but_pending_results_and_the_first_look_do_not() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let base = obs_with(pr("SUCCESS"));
        // 初回: 基準を作るだけで流さない
        beat(&core, base.clone()).await;
        let st = core.store.get_automaton().unwrap();
        assert_eq!(st.baselines.get("github"), Some(&base));
        assert!(st.last_beat_at.is_some() && core.engine.lock().unwrap().last_beat_at.is_some());
        assert!(queued_changes(&core, "collector").is_empty());
        // CI が実行中に入っても流さず、基準は前回の結果のまま
        beat(&core, obs_with(pr("PENDING"))).await;
        assert_eq!(core.store.get_automaton().unwrap().baselines.get("github"), Some(&base));
        // 落ちたら変化として収集役にためる。収集役が動いている・claude が使えない間もためたまま（変化を捨てない）
        beat(&core, obs_with(pr("FAILURE"))).await;
        assert_eq!(queued_changes(&core, "collector"), vec!["PR o/r#7「直す」 の CI: SUCCESS → FAILURE"]);
        let wf = engine_workflow(&core).unwrap();
        assert_eq!(flush_agents(&core, &wf, Sw::read(&core).unwrap(), None).await.unwrap(), 0, "claude が無い");
        assert_eq!(queued_changes(&core, "collector").len(), 1);
        assert!(core.engine.lock().unwrap().nodes.contains_key("github"), "働いたノードを画面に出す");
    }

    #[tokio::test]
    async fn a_round_is_recorded_as_eventful_only_when_it_moves_something() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let states = || core.store.list_runs().unwrap().iter().map(|r| (r.state, r.repeats)).collect::<Vec<_>>();
        // 何も新着になっていなければ、流れも記録も起きない
        look_at_new_tasks(&core).await;
        assert!(states().is_empty());
        // 人の担当は、着手できるかを確かめるだけで終わる
        stuck(&core, "返品の電話をする", TaskStatus::Todo, Executor::Human);
        look_at_new_tasks(&core).await;
        assert_eq!(states(), [(RunState::Quiet, 1)]);
        let t = core.store.create_task(NewTask { title: "在庫の表示を直す".into(), plan: Some(vec![]), ..Default::default() }).unwrap();
        look_at_new_tasks(&core).await;
        // 流れたチケットは、もう一度は流れない
        look_at_new_tasks(&core).await;
        assert_eq!(states(), [(RunState::Done, 1), (RunState::Quiet, 1)]);
        let done = core.store.list_runs().unwrap().remove(0);
        assert_eq!(done.steps.iter().map(|s| s.node.as_str()).collect::<Vec<_>>(), ["arrived", "startable", "planned", "ready", "stages", "worker"]);
        assert_eq!(done.functions, ["", "starting", "organize", "execute"]);
        let last = done.steps.last().unwrap();
        assert_eq!((last.result.as_str(), last.items.clone()), ("1件を順番待ちに入れた", vec![format!("#{} 在庫の表示を直す", t.id)]));
    }

    #[tokio::test]
    async fn a_task_starts_whenever_it_becomes_startable() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let t = stuck(&core, "送料の計算を直す", TaskStatus::Todo, Executor::Human);
        look_at_new_tasks(&core).await;
        assert!(queued_work(&core).is_empty());
        let started = vec![(t.id, "worker".to_string())];
        // 担当を AI に変えた
        core.store.update_task(t.id, TaskPatch { executor: Some(Executor::Background), ..Default::default() }).unwrap();
        look_at_new_tasks(&core).await;
        assert_eq!(queued_work(&core), started);
        // 止まっていたチケットを新着に戻した
        core.store.unqueue_work(t.id).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::NeedsYou), ..Default::default() }).unwrap();
        look_at_new_tasks(&core).await;
        assert!(queued_work(&core).is_empty());
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Todo), ..Default::default() }).unwrap();
        look_at_new_tasks(&core).await;
        assert_eq!(queued_work(&core), started);
        // 着手できるかに関わらない書き込みでは流れない
        core.store.unqueue_work(t.id).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Todo), title: Some("送料の計算".into()), ..Default::default() }).unwrap();
        assert!(core.store.take_arrivals().is_empty());
    }

    #[tokio::test]
    async fn tasks_that_could_not_flow_are_picked_up_later() {
        let (core, _) = core_with_sink();
        let mut clock = Clock::default();
        // 自動実行が OFF の間に来た新着は、ON にした時に流れる
        let t = stuck(&core, "領収書の宛名を直す", TaskStatus::Todo, Executor::Background);
        run_tick(&core, &mut clock).await;
        assert!(queued_work(&core).is_empty());
        agent_on(&core);
        run_tick(&core, &mut clock).await;
        assert_eq!(queued_work(&core), vec![(t.id, "worker".to_string())]);
        // きっかけの無い図で流れ先が無かった新着は、図を直して保存すると流れる
        save(&core, |wf| remove(wf, "arrived"));
        let u = stuck(&core, "注文の並びを直す", TaskStatus::Todo, Executor::Background);
        look_at_new_tasks(&core).await;
        assert_eq!(queued_work(&core).len(), 1);
        crate::commands::apply_workflow(&core, None).unwrap();
        look_at_new_tasks(&core).await;
        assert_eq!(queued_work(&core), vec![(t.id, "worker".to_string()), (u.id, "worker".to_string())]);
    }

    #[tokio::test]
    async fn the_engine_reacts_to_a_new_task_without_waiting_for_its_clock() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        // 5分ごとのきっかけは GitHub を見に行くので外す
        save(&core, |wf| remove(wf, "every_5min"));
        let before = stuck(&core, "起動の前からある新着", TaskStatus::Todo, Executor::Background);
        core.store.take_arrivals();
        spawn(core.clone());
        let wait = |n: usize| {
            let core = core.clone();
            async move {
                for _ in 0..150 {
                    if queued_work(&core).len() == n {
                        return true;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                false
            }
        };
        assert!(wait(1).await, "起動した時は、今ある新着を流す");
        let t = stuck(&core, "起動の後に来た新着", TaskStatus::Todo, Executor::Background);
        assert!(wait(2).await, "時計（10秒）を待たずに流す");
        assert_eq!(queued_work(&core).iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![before.id, t.id]);
    }

    #[tokio::test]
    async fn a_round_that_fails_is_recorded_with_the_node_and_the_reason() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let mut wf = engine_workflow(&core).unwrap();
        node_mut(&mut wf, "retry").config.insert("op".into(), "unknown".into());
        let t = stuck(&core, "止まった", TaskStatus::Running, Executor::Background);
        let mut w = Walk::new(&core, &wf, Sw::read(&core).unwrap());
        let mut item = task_item(&core, &t, "", &BTreeMap::new()).unwrap();
        item.fields.insert("transient".into(), true.into());
        assert!(w.fire(wf.node("run_error").unwrap(), Batch { flow: Flow::Tasks, items: vec![item] }).await.is_err());
        w.finish();
        let run = core.store.list_runs().unwrap().remove(0);
        assert_eq!(run.state, RunState::Error);
        assert_eq!(run.steps.last().unwrap().node, "retry");
        assert!(run.result.contains("操作が不正です") && run.steps.last().unwrap().result == run.result);
    }

    #[tokio::test]
    async fn the_github_node_reports_only_what_it_is_set_to_watch() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        save(&core, |wf| {
            node_mut(wf, "github").config.insert("pr_ci".into(), json!(false));
        });
        beat(&core, obs_with(pr("SUCCESS"))).await;
        beat(&core, obs_with(pr("FAILURE"))).await;
        assert!(queued_changes(&core, "collector").is_empty(), "CI は見ない設定");
        let f = DiffFilter { pr_ci: false, ..DiffFilter::ALL };
        let mut reviewed = pr("FAILURE");
        reviewed.review = "APPROVED".into();
        assert_eq!(diff_with(&obs_with(pr("SUCCESS")), &obs_with(reviewed), &f).len(), 1, "レビューは見る");
    }

    #[test]
    fn a_task_that_stops_goes_to_the_pusher_before_the_human() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let t = stuck(&core, "止まった", TaskStatus::NeedsYou, Executor::Background);
        core.toast("needs_you", "x", Some(t.id));
        assert_eq!(queued(&core, "pusher"), vec![(t.id, "止まったばかり".to_string())]);
        // 同じチケットが何度止まっても1件にまとまる
        core.toast("needs_you", "x", Some(t.id));
        assert_eq!(queued(&core, "pusher").len(), 1);
        // 完了の知らせでは回さない
        let done = stuck(&core, "終わった", TaskStatus::Done, Executor::Background);
        core.toast("done", "x", Some(done.id));
        assert_eq!(queued(&core, "pusher").len(), 1);
        for id in ["settled", "pushable", "push_cap", "pusher"] {
            assert!(core.engine.lock().unwrap().nodes.contains_key(id), "{id} を働いたノードとして出す");
        }
    }

    #[test]
    fn the_pusher_leaves_alone_what_others_own() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        // 秘書が結果を待っているチケット（秘書が受け答えする）
        let awaited = stuck(&core, "秘書が待つ", TaskStatus::NeedsYou, Executor::Background);
        core.secretary.await_result(awaited.id);
        core.toast("needs_you", "x", Some(awaited.id));
        // PR レビューのチケット（検品の仕組みが回す）
        let gate_task = core.store.create_task(NewTask { title: "検品".into(), source: Some(gate::SOURCE_GATE.into()), ..Default::default() }).unwrap();
        core.store.update_task(gate_task.id, TaskPatch { status: Some(TaskStatus::NeedsYou), ..Default::default() }).unwrap();
        core.toast("needs_you", "x", Some(gate_task.id));
        // 人が手で止めたチケット
        let stopped = stuck(&core, "止めた", TaskStatus::Blocked, Executor::Background);
        let blocker = format!("手動で停止しました{}", orchestrator::STOPPED_BLOCKER_SUFFIX);
        core.store.update_task(stopped.id, TaskPatch { blocker: Some(blocker), ..Default::default() }).unwrap();
        core.toast("blocked", "x", Some(stopped.id));
        // 見張り中のブロック（トークンを使わずに見張る）
        let watched = stuck(&core, "見張り中", TaskStatus::Blocked, Executor::Background);
        core.store.set_watch(watched.id, Some(&Watch { url: PR_URL.into(), until: WatchUntil::Merged })).unwrap();
        core.toast("blocked", "x", Some(watched.id));
        assert_eq!(queued(&core, "pusher"), vec![]);
        // 自動実行が OFF なら流さない
        let (off, _) = core_with_sink();
        let t = stuck(&off, "OFF", TaskStatus::NeedsYou, Executor::Background);
        off.toast("needs_you", "x", Some(t.id));
        assert_eq!(queued(&off, "pusher"), vec![]);
    }

    #[test]
    fn blocked_handoff_explains_why_it_stopped_and_keeps_the_evidence() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let t = stuck(&core, "入荷状況", TaskStatus::Blocked, Executor::Background);
        core.store.update_task(t.id, TaskPatch {
            brief: Some(crate::models::ReportBrief {
                reported_at: crate::store::now_rfc3339(),
                evidence: Some("入荷日が未登録".into()), ..Default::default()
            }),
            ..Default::default()
        }).unwrap();
        for _ in 0..2 {
            core.store.add_event(t.id, "push", "次の一手").unwrap();
        }
        core.toast("blocked", "x", Some(t.id));
        let task = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!(task.status, TaskStatus::NeedsYou);
        assert!(task.needs.unwrap().contains("api#1 のマージ待ち"));
        assert_eq!(task.brief.unwrap().evidence.as_deref(), Some("入荷日が未登録"));
        assert!(task.blocker.is_none());
    }

    #[test]
    fn pushing_without_progress_has_a_ceiling_then_the_human_owns_it() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let t = stuck(&core, "進まない", TaskStatus::NeedsYou, Executor::Background);
        for _ in 0..2 {
            core.store.add_event(t.id, "push", "次の一手").unwrap();
        }
        core.toast("needs_you", "x", Some(t.id));
        assert_eq!(queued(&core, "pusher"), vec![], "上限に達したら推進役に回さない");
        assert_eq!(core.store.drive_stats("").unwrap().handed_off, 1);
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().needs.as_deref(), Some("結果を確認してください"), "人への頼みはそのまま");
        // 人に回した後は、人の返事（前進）が来るまで何度止まっても回さない
        core.toast("needs_you", "x", Some(t.id));
        assert_eq!(core.store.drive_stats("").unwrap().handed_off, 1);
        core.store.add_event(t.id, "note", "自分: B案で").unwrap();
        core.toast("needs_you", "x", Some(t.id));
        assert_eq!(queued(&core, "pusher"), vec![(t.id, "止まったばかり".to_string())], "人が返事をしたらまた推進役が見る");
    }

    #[tokio::test]
    async fn pushing_hands_the_task_to_the_worker_with_the_pushers_instructions() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let t = stuck(&core, "人の担当", TaskStatus::NeedsYou, Executor::Human);
        let err = push_task(&core, t.id, "PR を作る", None).await.unwrap_err();
        assert!(err.to_string().contains("executor=background"), "{err}");
        let pushed = push_task(&core, t.id, "設定変更の PR を作る", Some(Executor::Background)).await.unwrap();
        assert_eq!(pushed.executor, Executor::Background);
        // 推進役の指示で実行役に渡す（同時実行の上限を守るため、空き枠ができ次第動かす）
        assert_eq!(queued_work(&core), vec![(t.id, "push".to_string())]);
        let next = instructions(&core, t.id);
        assert!(next.contains("推進役が送っています。利用者の返事ではありません") && next.ends_with("設定変更の PR を作る"), "{next}");
        assert_eq!(core.store.drive_stats("").unwrap().pushed, 1);
        assert!(push_task(&core, t.id, "PR を直す", None).await.is_err(), "実行役に渡し済みのチケットは重ねて扱わない");
        let fresh = stuck(&core, "新着", TaskStatus::Todo, Executor::Background);
        assert!(push_task(&core, fresh.id, "  ", None).await.is_err(), "空の指示は断る");
    }

    #[test]
    fn a_late_handoff_cannot_replace_a_manual_pause_or_a_running_task() {
        let (core, _) = core_with_sink();
        let t = stuck(&core, "書籍の在庫", TaskStatus::Running, Executor::Desktop);
        assert!(hand_off_task(&core, t.id, "古い依頼", "pusher", Default::default()).is_err());
        core.store.update_task(t.id, TaskPatch {
            status: Some(TaskStatus::Blocked), blocker: Some(orchestrator::STOPPED_BLOCKER_SUFFIX.into()), ..Default::default()
        }).unwrap();
        assert!(hand_off_task(&core, t.id, "古い依頼", "pusher", Default::default()).is_err());
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Blocked);
        assert_eq!(core.store.count_events_since_progress(t.id, "handoff", "").unwrap(), 0);
    }

    #[test]
    fn handing_off_narrows_the_ask_and_does_not_loop_back_to_the_pusher() {
        let (core, sink) = core_with_sink();
        agent_on(&core);
        let t = stuck(&core, "承認待ち", TaskStatus::NeedsYou, Executor::Background);
        let h = hand_off_task(&core, t.id, "PR #1080 を approve してマージしてください", "pusher", Default::default()).unwrap();
        assert_eq!((h.status, h.needs.as_deref()), (TaskStatus::NeedsYou, Some("PR #1080 を approve してマージしてください")));
        assert!(sink.names().iter().any(|n| n == crate::events::TOAST), "人には知らせる");
        assert_eq!(queued(&core, "pusher"), vec![], "人に回したものを推進役に戻さない");
        assert!(hand_off_task(&core, t.id, " ", "pusher", Default::default()).is_err());
    }

    #[tokio::test]
    async fn a_watched_pr_reaching_its_state_has_the_worker_continue() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let bg = stuck(&core, "AI が待つ", TaskStatus::Blocked, Executor::Background);
        let human = stuck(&core, "人が待つ", TaskStatus::Blocked, Executor::Human);
        let other = stuck(&core, "まだ", TaskStatus::Blocked, Executor::Background);
        let merged = Watch { url: PR_URL.into(), until: WatchUntil::Merged };
        core.store.set_watch(bg.id, Some(&merged)).unwrap();
        core.store.set_watch(human.id, Some(&merged)).unwrap();
        core.store.set_watch(other.id, Some(&Watch { url: "https://github.com/o/r/pull/8".into(), until: WatchUntil::Merged })).unwrap();
        let mut obs = Observation::default();
        obs.watched.insert(PR_URL.into(), WatchedState { unavailable_count: 0, state: "MERGED".into(), checks: "SUCCESS".into() });
        obs.watched.insert("https://github.com/o/r/pull/8".into(), WatchedState { unavailable_count: 0, state: "OPEN".into(), checks: "SUCCESS".into() });
        beat(&core, obs).await;

        // 待っていたことを書いた指示で、実行役に続きをさせる
        assert_eq!(queued_work(&core), vec![(bg.id, "worker".to_string())]);
        assert!(instructions(&core, bg.id).contains(&format!("待っていたこと（{PR_URL} がマージ）が起きた")), "{}", instructions(&core, bg.id));
        // 担当が人のままでは着手されないので、推進役に担当を見直させる
        assert_eq!(queued(&core, "pusher"), vec![(human.id, "待っていたことが起きたが、担当が AI ではない".to_string())]);
        assert_eq!(core.store.get_task(other.id).unwrap().unwrap().status, TaskStatus::Blocked, "まだ満たさないものは待つ");
        // 見張りは比べる様子に入れない
        assert!(core.store.get_automaton().unwrap().baselines["github"].watched.is_empty());
        let sample = || core.store.board_cards().unwrap().into_iter().find(|c| c.task.id == other.id).unwrap().watch_sample.unwrap();
        let saved = sample();
        assert_eq!(saved.state, "OPEN");
        beat(&core, Observation::default()).await;
        assert_eq!(sample(), saved);
        assert!(core.store.get_automaton().unwrap().watched.is_empty(), "以前の結果で再開しない");
    }

    #[tokio::test]
    async fn watch_reservation_requires_current_evidence_and_preserves_other_instructions() {
        let (core,_) = core_with_sink();
        agent_on(&core);
        let s = &core.store;
        let watch = Watch {url:PR_URL.into(),until:WatchUntil::ChecksPassed};
        let ticket = || {
            let t = stuck(&core,"在庫照合",TaskStatus::Blocked,Executor::Background);
            s.set_watch(t.id,Some(&watch)).unwrap();
            t.id
        };
        let id = ticket();
        let other = ticket();
        let observed = |checks:&str| {
            let mut obs = Observation::default();
            obs.watched.insert(PR_URL.into(),WatchedState {state:"OPEN".into(),checks:checks.into(),..Default::default()});
            obs
        };
        beat(&core,observed("SUCCESS")).await;
        let reservation = || s.queued_work().unwrap().into_iter().find(|w|w.task_id==id).unwrap();
        let old = reservation();
        assert_eq!(old.watch_resume.as_ref(),Some(&watch));
        s.queue_work(other,PUSHED,"別の指示").unwrap();
        orchestrator::recover_on_startup(&core).unwrap();
        assert!(!s.claim_work(&old).unwrap());
        assert!(s.get_automaton().unwrap().watch_history.contains_key(PR_URL));
        beat(&core,observed("SUCCESS")).await;
        beat(&core,Observation::default()).await;
        assert!(!s.claim_work(&old).unwrap());
        assert!(s.is_queued(id).unwrap());
        beat(&core,observed("FAILURE")).await;
        assert!(!s.claim_work(&old).unwrap());
        assert!(!s.is_queued(id).unwrap());
        assert_eq!(s.get_watch(id).unwrap(),Some(watch.clone()));
        assert_eq!(instructions(&core,other),"別の指示");
        assert!(queued_work(&core).iter().all(|(t,_)|*t!=id));
        assert!(queued(&core,"pusher").iter().any(|(t,_)|*t==id));
        beat(&core,observed("SUCCESS")).await;
        let changed = reservation();
        s.set_watch(id,Some(&Watch {url:PR_URL.into(),until:WatchUntil::Merged})).unwrap();
        assert!(!s.claim_work(&changed).unwrap());
        assert!(!s.is_queued(id).unwrap());
        s.set_watch(id,Some(&watch)).unwrap();
        beat(&core,observed("SUCCESS")).await;
        let ready = reservation();
        assert!(s.claim_work(&ready).unwrap());
        assert!(!s.claim_work(&ready).unwrap());
        assert!(s.get_watch(id).unwrap().is_none());
        for _ in 0..40 { s.add_event(id,"progress","照合中").unwrap(); }
        let events = s.events_with_replies(id,1,true).unwrap();
        let decisions:Vec<_> = events.iter().filter(|e|e.kind.starts_with("watch_")).collect();
        assert_eq!(decisions.len(),2);
        assert_eq!(decisions[0].kind,"watch_recheck");
        assert!(decisions[0].text.contains("FAILURE"));
        assert_eq!(decisions[1].kind,"watch_ready");
        assert!(decisions[1].text.contains("SUCCESS") && decisions[1].text.contains(PR_URL));
    }

    #[tokio::test]
    async fn unavailable_watch_rechecks_then_replans_without_inventing_completion() {
        let (core,_) = core_with_sink();
        agent_on(&core);
        let t = stuck(&core,"入荷確認",TaskStatus::Blocked,Executor::Background);
        let watch = Watch {url:ISSUE_URL.into(),until:WatchUntil::Closed};
        core.store.set_watch(t.id,Some(&watch)).unwrap();
        let sample = || core.store.board_cards().unwrap().into_iter().find(|c|c.task.id==t.id).unwrap().watch_sample.unwrap();
        let observed = |state:&str| {
            let mut obs = Observation::default();
            obs.watched.insert(ISSUE_URL.into(),WatchedState {state:state.into(),..Default::default()});
            obs
        };
        beat(&core,observed("NOT_FOUND")).await;
        assert_eq!(sample().unavailable_count,1);
        beat(&core,Observation::default()).await;
        assert_eq!(sample().unavailable_count,1);
        beat(&core,observed("FORBIDDEN")).await;
        assert!(!sample().needs_review);
        assert!(queued(&core,"pusher").is_empty());
        beat(&core,observed("NOT_FOUND")).await;
        assert_eq!(sample().unavailable_count,3);
        assert!(sample().needs_review);
        assert!(queued_work(&core).is_empty());
        let req = core.agent_queue.lock().unwrap()["pusher"][0].clone();
        assert!(req.note.contains("成否は不明") && req.note.contains(ISSUE_URL));
        assert!(current_watch_request(&core,&req).unwrap());
        beat(&core,observed("OPEN")).await;
        assert_eq!(sample().unavailable_count,0);
        assert!(!current_watch_request(&core,&req).unwrap());
        assert!(queued_work(&core).is_empty());
        beat(&core,observed("NOT_FOUND")).await;
        assert_eq!(sample().unavailable_count,1);
        assert!(!current_watch_request(&core,&req).unwrap());
        beat(&core,observed("CLOSED")).await;
        assert!(queued_work(&core).iter().any(|(id,_)| *id==t.id));
    }

    #[test]
    fn missing_fields_and_nested_errors_do_not_count_as_unavailable_targets() {
        let urls = vec![PR_URL.to_string(),ISSUE_URL.to_string()];
        for data in [r#"{"data":{"w0":{}}}"#,
            r#"{"data":{"w0":{"state":"OPEN"},"w1":null},"errors":[{"path":["w0","commits"],"type":"FORBIDDEN"},{"path":["w1"],"type":"RATE_LIMITED"}]}"#] {
            assert!(read_observation(data,&[],&urls,true).unwrap().watched.is_empty());
        }
        let old: WatchedState = serde_json::from_str(r#"{"state":"NOT_FOUND","checks":""}"#).unwrap();
        assert!(old.setback(WatchUntil::Merged).is_none());
        let prior: crate::models::WatchSample = serde_json::from_str(r#"{"state":"OPEN","checks":"","at":"previous"}"#).unwrap();
        assert_eq!(prior.unavailable_count,0);
    }

    #[tokio::test]
    async fn failed_checks_and_closed_unmerged_prs_are_replanned_without_claiming_success() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let ticket = |until| {
            let t = stuck(&core, "入荷処理", TaskStatus::Blocked, Executor::Background);
            core.store.set_watch(t.id, Some(&Watch { url: PR_URL.into(), until })).unwrap();
            t
        };
        let ci = ticket(WatchUntil::ChecksPassed);
        let merge = ticket(WatchUntil::Merged);
        let paused = ticket(WatchUntil::ChecksPassed);
        core.store.update_task(paused.id, TaskPatch {
            blocker: Some(orchestrator::STOPPED_BLOCKER_SUFFIX.into()), ..Default::default()
        }).unwrap();
        let observed = |state: &str, checks: &str| {
            let mut obs = Observation::default();
            obs.watched.insert(PR_URL.into(), WatchedState { unavailable_count: 0, state: state.into(), checks: checks.into() });
            obs
        };
        for state in ["NOT_FOUND", "OPEN"] {
            beat(&core, observed(state, "PENDING")).await;
            assert!(queued(&core, "pusher").is_empty());
        }
        for checks in ["FAILURE", "ERROR"] {
            beat(&core, observed("OPEN", checks)).await;
            let q = queued(&core, "pusher");
            assert_eq!(q.len(), 1);
            assert_eq!(q[0].0, ci.id);
            assert!(q[0].1.contains("CI が失敗") && q[0].1.contains(PR_URL));
            assert!(queued_work(&core).is_empty());
        }
        let request = core.agent_queue.lock().unwrap()["pusher"][0].clone();
        assert!(current_watch_request(&core, &request).unwrap());
        beat(&core, observed("OPEN", "PENDING")).await;
        assert!(!current_watch_request(&core, &request).unwrap());
        assert!(push_task(&core, ci.id, "再開", None).await.is_err());
        beat(&core, observed("CLOSED", "SUCCESS")).await;
        assert!(queued_work(&core).is_empty());
        let q = queued(&core, "pusher");
        assert_eq!(q.len(), 2);
        for t in [ci, merge] {
            assert!(q.iter().any(|(id, reason)| *id == t.id && reason.contains("未マージ")));
            push_task(&core, t.id, "後継の PR を調べる", None).await.unwrap();
            assert!(instructions(&core, t.id).contains("後継の PR"));
        }
    }

    #[tokio::test]
    async fn watch_reassessment_is_bounded_and_does_not_act_on_a_failed_fetch() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let t = stuck(&core, "在庫確認", TaskStatus::Blocked, Executor::Background);
        core.store.set_watch(t.id, Some(&Watch { url: PR_URL.into(), until: WatchUntil::Merged })).unwrap();
        let mut obs = Observation::default();
        obs.watched.insert(PR_URL.into(), WatchedState { unavailable_count: 0, state: "CLOSED".into(), checks: String::new() });
        beat(&core, obs.clone()).await;
        let request = core.agent_queue.lock().unwrap().remove("pusher").unwrap().remove(0);
        watched_urls(&core, &core.store.list_watches().unwrap()).unwrap();
        assert!(!current_watch_request(&core, &request).unwrap());
        assert!(core.store.get_automaton().unwrap().watch_history.contains_key(PR_URL));
        for _ in 0..2 {
            core.store.add_event(t.id, "watch_review", &request.note).unwrap();
        }
        core.agent_given.lock().unwrap().insert("pusher".into(), vec![t.id]);
        beat(&core, obs.clone()).await;
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Blocked);
        core.agent_given.lock().unwrap().clear();
        beat(&core, obs).await;
        assert!(queued(&core, "pusher").is_empty());
        let current = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!(current.status, TaskStatus::NeedsYou);
        assert!(current.needs.unwrap().contains("未マージ"));
    }

    #[test]
    fn watch_batches_cover_every_url_even_if_a_batch_fails() {
        let (core, _) = core_with_sink();
        let mut watches: Vec<_> = (1..=(MAX_WATCHED * 2 + 3) as i64).map(|id| (id, Watch {
            url: format!("https://github.com/acme/book/pull/{id}"), until: WatchUntil::Merged,
        })).collect();
        watches.push(watches[0].clone());
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..3 {
            let batch = watched_urls(&core, &watches).unwrap();
            assert_eq!(batch.len(), MAX_WATCHED);
            seen.extend(batch);
        }
        assert_eq!(seen.len(), watches.len() - 1);
        watches.truncate(1);
        assert_eq!(watched_urls(&core, &watches).unwrap(), [watches[0].1.url.clone()]);
    }

    #[test]
    fn targeted_watch_reads_only_the_requested_resources() {
        let urls = vec![PR_URL.to_string(), ISSUE_URL.to_string()];
        let args = watch_args(&urls);
        assert!(args[3].contains("resource(url: $w1)") && args[3].contains("statusCheckRollup"));
        assert!(!args[3].contains("search(") && !args[3].contains("viewer") && !args[3].contains(PR_URL));
        assert_eq!(args[5], format!("w0={PR_URL}"));
        let data = r#"{"data":{"w0":{"state":"OPEN","commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"FAILURE"}}}]}},"w1":null},"errors":[{"path":["w1"],"type":"FORBIDDEN"}]}"#;
        let obs = read_observation(data, &[], &urls, true).unwrap();
        assert_eq!(obs.watched[ISSUE_URL].state, "FORBIDDEN");
        assert!(obs.watched[PR_URL].setback(WatchUntil::ChecksPassed).is_some());
        assert!(parse_observation(data, &[], &urls).is_err());
    }

    #[test]
    fn watched_states_are_read_from_the_same_gh_call() {
        let watched = vec![PR_URL.to_string(), ISSUE_URL.to_string(), "https://github.com/o/gone/pull/1".to_string()];
        let args = gh_args(&[], &watched);
        let q = &args[3];
        assert!(q.contains("$w0: URI!") && q.contains("w2: resource(url: $w2)"), "{q}");
        assert!(args.windows(2).any(|w| w == ["-f".to_string(), format!("w1={ISSUE_URL}")]));
        let json = r#"{"data":{"viewer":{"login":"me"},"prs":{"nodes":[]},"assigned":{"issueCount":0,"nodes":[]},
          "w0":{"state":"MERGED","commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}},
          "w1":{"state":"OPEN"},"w2":null},
          "errors":[{"type":"NOT_FOUND","path":["w2"],"message":"x"}]}"#;
        let o = parse_observation(json, &[], &watched).unwrap();
        assert_eq!(o.watched[PR_URL], WatchedState { unavailable_count: 0, state: "MERGED".into(), checks: "SUCCESS".into() });
        assert_eq!(o.watched[ISSUE_URL], WatchedState { unavailable_count: 0, state: "OPEN".into(), checks: String::new() });
        assert_eq!(o.watched["https://github.com/o/gone/pull/1"].state,"NOT_FOUND");
    }

    #[test]
    fn watch_targets_are_github_prs_and_issues_with_a_reachable_state() {
        assert_eq!(normalize_watch_url("https://github.com/o/r/pull/12#issuecomment-1"), Some("https://github.com/o/r/pull/12".into()));
        assert_eq!(normalize_watch_url("https://github.com/o/r/issues/3"), Some(ISSUE_URL.into()));
        for bad in ["https://example.com/o/r/pull/1", "https://github.com/-o/r/pull/1", "https://github.com/o/r/pull/x", "https://github.com/o/r/tree/main"] {
            assert_eq!(normalize_watch_url(bad), None, "{bad}");
        }
        assert_eq!(parse_watch(None, None).unwrap(), None);
        assert!(parse_watch(Some(PR_URL), None).is_err(), "片方だけは断る");
        assert!(parse_watch(Some(ISSUE_URL), Some("merged")).is_err(), "Issue はマージされない");
        assert_eq!(parse_watch(Some(ISSUE_URL), Some("closed")).unwrap().unwrap().until, WatchUntil::Closed);
        let open = WatchedState { unavailable_count: 0, state: "OPEN".into(), checks: "SUCCESS".into() };
        assert!(open.satisfies(WatchUntil::ChecksPassed) && !open.satisfies(WatchUntil::Merged) && !open.satisfies(WatchUntil::Closed));
        let closed = WatchedState { unavailable_count: 0, state: "CLOSED".into(), checks: String::new() };
        assert!(closed.satisfies(WatchUntil::Closed) && !closed.satisfies(WatchUntil::Merged));
    }

    /// AI エージェントにたまった、チケットの無い項目の一言
    fn queued_notes(core: &Core, node: &str) -> Vec<String> {
        core.agent_queue.lock().unwrap().get(node).map(|q| q.iter().filter(|i| i.task.is_none()).map(|i| i.note.clone()).collect()).unwrap_or_default()
    }

    #[tokio::test]
    async fn twelve_quiet_looks_in_a_row_make_the_rethinker_think_and_a_change_starts_the_count_over() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let quiet = obs_with(pr("SUCCESS"));
        // 初めて見た時は、出ている PR を出た PR として伝える（変化なので数えない）
        beat(&core, quiet.clone()).await;
        for _ in 0..11 {
            beat(&core, quiet.clone()).await;
        }
        assert_eq!(queued_notes(&core, "rethink"), Vec::<String>::new(), "11回ではまだ");
        assert_eq!(core.store.get_automaton().unwrap().counters["quiet"], 11, "数えた回数は再起動しても残る");
        // 変化があったら数え直す
        beat(&core, obs_with(pr("FAILURE"))).await;
        assert_eq!(core.store.get_automaton().unwrap().counters["quiet"], 0);
        let still = obs_with(pr("FAILURE"));
        for _ in 0..11 {
            beat(&core, still.clone()).await;
        }
        assert_eq!(queued_notes(&core, "rethink"), Vec::<String>::new());
        beat(&core, still.clone()).await;
        assert_eq!(queued_notes(&core, "rethink"), vec![prompts::DEFAULT_NOTE_QUIET.to_string()], "12回続いたら見直し役に考えさせる");
        assert_eq!(core.store.get_automaton().unwrap().counters["quiet"], 0, "達したら0に戻る");
        assert!(core.engine.lock().unwrap().nodes.contains_key("quiet"));
    }

    #[tokio::test]
    async fn a_failed_ci_on_a_task_pr_goes_back_to_the_worker_and_other_changes_to_the_pushers() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let t = core.store.create_task(NewTask { title: "直す".into(), source_url: Some(PR_URL.into()), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Blocked), ..Default::default() }).unwrap();
        // PR レビューのチケットは扱うチケットに数えない
        core.store.create_task(NewTask { title: "検品".into(), source: Some(gate::SOURCE_GATE.into()), source_url: Some(PR_URL.into()), ..Default::default() }).unwrap();
        beat(&core, obs_with(pr("SUCCESS"))).await;
        // CI が落ちた: 推進役を通さず、変化を書いた指示で実行役に直させる
        beat(&core, obs_with(pr("FAILURE"))).await;
        // 出ている PR は、同じ自動実行のスイッチでレビューにも回る
        let review = core.store.get_pr_gate(PR_URL).unwrap().expect("レビューのチケット").task_id;
        assert_eq!(queued_work(&core), vec![(t.id, "worker".to_string()), (review, "worker".to_string())]);
        let next = instructions(&core, t.id);
        assert!(next.contains("このチケットの PR で次のことが起きました: PR o/r#7「直す」 の CI: SUCCESS → FAILURE"), "{next}");
        assert!(queued(&core, "pusher").is_empty() && queued_changes(&core, "collector").is_empty(), "推進役・収集役は起こさない");
        core.store.unqueue_work(t.id).unwrap();

        // 承認された: 工程の無いチケットは推進役、工程の付いたチケットは開発の推進役に、変化を添えて渡す
        let mut approved = pr("FAILURE");
        approved.review = "APPROVED".into();
        beat(&core, obs_with(approved.clone())).await;
        assert_eq!(queued(&core, "pusher"), vec![(t.id, "GitHub で変化があった".to_string())]);
        core.store.update_task(t.id, TaskPatch { phase: Some(Some(crate::models::DevPhase::Qa)), plan: Some(phases::default_rules()), ..Default::default() }).unwrap();
        let mut commented = approved;
        commented.others_at = "2026-12-18T01:00:00Z".into();
        beat(&core, obs_with(commented)).await;
        assert_eq!(queued(&core, "dev_pusher"), vec![(t.id, "GitHub で変化があった".to_string())]);
        let q = core.agent_queue.lock().unwrap();
        let item = &q["dev_pusher"][0];
        assert_eq!((item.fields["change"].as_str(), item.fields["phase"].as_str()), (Some("pr_comment"), Some("qa")));
        let line = task_line(&core.store.get_task(t.id).unwrap().unwrap(), item);
        assert!(line.contains("\"phase\":\"QA\"") && line.contains("自分以外から新しいコメント"), "{line}");
    }

    #[test]
    fn schedules_of_a_minute_or_more_keep_their_interval_across_restarts() {
        let (core, _) = core_with_sink();
        let wf = workflow::default_workflow();
        let slow = wf.node("every_5min").unwrap();
        assert!(Clock::default().due(&core, slow).unwrap());
        assert!(!Clock::default().due(&core, slow).unwrap(), "再起動しても5分たつまで動かない");
        let mut fast = slow.clone();
        fast.config.extend([("every".to_string(), json!(10)), ("unit".to_string(), json!("sec"))]);
        let mut clock = Clock::default();
        assert!(clock.due(&core, &fast).unwrap());
        assert!(!clock.due(&core, &fast).unwrap());
    }


    #[tokio::test]
    async fn new_tasks_are_started_only_as_the_workflow_says() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let review = core.store.create_task(NewTask { title: "検品".into(), source: Some(gate::SOURCE_GATE.into()), plan: Some(vec![]), ..Default::default() }).unwrap();
        let human = stuck(&core, "人", TaskStatus::Todo, Executor::Human);
        // 条件が通したチケットだけが「実行役: 新着のチケットに着手する」に届く
        let wf = engine_workflow(&core).unwrap();
        let globals = global_fields(&core).unwrap();
        let startable = wf.node("startable").unwrap();
        let watched = BTreeMap::new();
        let pass = |t: &Task| filter_holds(startable, &task_item(&core, t, "", &watched).unwrap(), &globals);
        let bg = stuck(&core, "AI", TaskStatus::Todo, Executor::Background);
        assert!(pass(&bg));
        assert!(pass(&review), "PR レビューのチケットも同じ条件で着手させる");
        assert!(!pass(&human));
        // 届いたチケットは、チケットの中身から作る最初の指示で順番待ちに入る
        look_at_new_tasks(&core).await;
        // PR レビューのチケットも、自動実行のスイッチで同じように着手する
        assert_eq!(queued_work(&core), vec![(review.id, "worker".to_string()), (bg.id, "worker".to_string())]);
        assert_eq!(instructions(&core, bg.id), "");
    }

    /// 新着のチケットを1回見る（10秒ごとの刻みの、新着の分）
    /// 新着になったチケットを図に流す
    async fn look_at_new_tasks(core: &SharedCore) {
        arrivals(core, &engine_workflow(core).unwrap(), Sw::read(core).unwrap()).await.unwrap();
    }

    /// 今ある新着を全部、もう一度流す
    async fn look_again(core: &SharedCore) {
        core.store.note_all_arrivals().unwrap();
        look_at_new_tasks(core).await;
    }

    fn undecided(core: &Core, title: &str) -> Task {
        core.store.create_task(NewTask { title: title.into(), executor: Some(Executor::Background), ..Default::default() }).unwrap()
    }

    // 実際の刻みで新着→計画役→計画の結果→実行役を通す。定期の外部観測だけを止める。
    fn planning_flow(core: &Core, planner: bool) {
        save(core, |wf| {
            for n in wf.nodes.iter_mut().filter(|n| n.kind == NodeKind::Schedule) {
                n.enabled = false;
            }
            if !planner { remove(wf, "planner"); }
        });
    }

    fn accept_for_planning(core: &Core, id: i64) {
        let items = core.agent_queue.lock().unwrap().remove("planner").unwrap();
        assert_eq!(items.iter().map(|i| i.task).collect::<Vec<_>>(), vec![Some(id)]);
        core.store.add_event(id, PLAN_ASKED, "計画役が段階を決める").unwrap();
        core.agent_given.lock().unwrap().insert("planner".into(), vec![id]);
    }

    #[tokio::test]
    async fn pushed_arrival_keeps_its_first_instruction_through_planning() {
        let (core, _) = core_with_sink();
        planning_flow(&core, true);
        agent_on(&core);
        let id = undecided(&core, "在庫を確認").id;
        push_task(&core, id, "西側の棚に限定", None).await.unwrap();
        let expected = prompts::push_instructions("西側の棚に限定");
        let mut clock = Clock::default();
        run_tick(&core, &mut clock).await;
        assert_eq!(queued(&core, "planner").len(), 1, "推進役から先に指示を受けても計画を飛ばさない");
        core.store.note_all_arrivals().unwrap();
        run_tick(&core, &mut clock).await;
        assert!(push_task(&core, id, "別の指示", None).await.is_err());
        assert!(!core.store.queue_work_if_free(id, "worker", "後着の指示").unwrap());
        assert!(!core.store.claim_work(&core.store.queued_work().unwrap()[0]).unwrap());
        assert_eq!(instructions(&core, id), expected);
        accept_for_planning(&core, id);
        phases::set_plan(&core, id, vec![], None, "計画役").unwrap();
        run_tick(&core, &mut clock).await;
        assert!(queued(&core, "planner").is_empty());
        assert!(core.agent_given.lock().unwrap().is_empty());
        assert_eq!(core.store.list_events(id, 20).unwrap().iter().filter(|e| e.kind == "push").count(), 1);
        let work = core.store.queued_work().unwrap().pop().unwrap();
        assert_eq!(work.instructions, expected);
        assert!(core.store.claim_work(&work).unwrap());
        assert!(!core.store.claim_work(&work).unwrap());
    }

    #[tokio::test]
    async fn pushed_arrival_does_not_wait_for_an_unreachable_planner() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        save(&core, |wf| wf.edges.retain(|e| e.to != "planner"));
        let id = undecided(&core, "書籍の照合").id;
        push_task(&core, id, "西側の棚に限定", None).await.unwrap();
        let wf = engine_workflow(&core).unwrap();
        let sw = Sw::read(&core).unwrap();
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        assert_eq!(core.store.get_task(id).unwrap().unwrap().status, TaskStatus::Todo);
        look_at_new_tasks(&core).await;
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        let card = &core.store.board_cards().unwrap()[0];
        assert_eq!(card.task.status, TaskStatus::NeedsYou);
        assert!(card.task.needs.as_deref().unwrap().contains("計画役に届きませんでした"));
        assert!(!card.queued);
        assert_eq!(instructions(&core, id), prompts::push_instructions("西側の棚に限定"));
    }

    #[tokio::test]
    async fn pushed_arrival_from_a_previous_version_defers_to_approval_even_after_startup() {
        use crate::models::{Approval, ApprovalStatus};
        let (core, _) = core_with_sink();
        agent_on(&core);
        planning_flow(&core, true);
        let id = undecided(&core, "書店の在庫を照合").id;
        core.store.queue_work(id, PUSHED, "東側の棚").unwrap();
        core.store.take_arrivals();
        core.store.note_all_arrivals().unwrap();
        let approval = |name: &str| Approval {
            id:name.into(), task_id:Some(id), requester:"worker".into(), tool_name:"Read".into(), input:json!({}),
            summary:"在庫の確認".into(), status:ApprovalStatus::Pending, created_at:now_rfc3339(), decided_at:None,
        };
        let mut clock = Clock::default();
        core.store.insert_approval(&approval("books")).unwrap();
        run_tick(&core, &mut clock).await;
        assert!(queued(&core, "planner").is_empty());
        core.store.set_approval_status("books", ApprovalStatus::Denied).unwrap();
        run_tick(&core, &mut clock).await;
        accept_for_planning(&core, id);
        phases::set_plan(&core, id, vec![], None, "計画役").unwrap();
        let queued = core.store.queued_work().unwrap().pop().unwrap();
        core.store.insert_approval(&approval("inventory")).unwrap();
        assert!(!core.store.claim_work(&queued).unwrap(), "起動直前の承認で予約を取り消さない");
        run_tick(&core, &mut clock).await;
        assert_eq!(instructions(&core, id), "東側の棚");
        core.store.set_approval_status("inventory", ApprovalStatus::Denied).unwrap();
        assert!(core.store.claim_work(&queued).unwrap());
    }

    #[tokio::test]
    async fn pushed_arrival_does_not_consume_a_newer_human_decision() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        planning_flow(&core, true);
        let id = undecided(&core, "書店の棚卸し").id;
        push_task(&core, id, "西側の棚に限定", None).await.unwrap();
        let mut clock = Clock::default();
        run_tick(&core, &mut clock).await;
        accept_for_planning(&core, id);
        let old = core.store.get_task(id).unwrap().unwrap();
        core.store.update_task(id, TaskPatch {
            status: Some(TaskStatus::NeedsYou), needs: Some("返品分も含めますか".into()), ..Default::default()
        }).unwrap();
        assert!(ask_human_to_plan(&core, &old, prompts::PLAN_UNDECIDED).is_err());
        assert!(phases::plan_new_task(&core, &old, vec![], None, "旧版".into()).is_err());
        run_tick(&core, &mut clock).await;
        let card = &core.store.board_cards().unwrap()[0];
        assert_eq!(card.task.needs.as_deref(), Some("返品分も含めますか"));
        assert!(!card.queued && card.task.plan.is_none());
        assert_eq!(core.store.count_events_since_progress(id, "handoff", "").unwrap(), 0);
        assert_eq!(instructions(&core, id), prompts::push_instructions("西側の棚に限定"));
    }

    #[tokio::test]
    #[ignore = "rustc で計画役と実行役の代役を一時ディレクトリにビルドする"]
    async fn pushed_arrival_mcp_plan_reaches_the_worker_process_exactly_once() {
        use crate::mcp::{McpScope, test_call};
        let dir = tempfile::tempdir().unwrap();
        let core = recording_agent(dir.path());
        planning_flow(&core, true);
        let cwd = dir.path().join("shop");
        std::fs::create_dir(&cwd).unwrap();
        let pusher = || McpScope::Agent("pusher".into());
        let (err, created) = test_call(&core, pusher(), "create_task",
            json!({"title":"書店の在庫差を調べる","cwd":cwd,"executor":"background"})).await;
        assert!(!err, "{created}");
        let id = created["id"].as_i64().unwrap();
        let (err, pushed) = test_call(&core, pusher(), "push_task",
            json!({"id":id,"instructions":"西側の棚に限定"})).await;
        assert!(!err, "{pushed}");
        let mut clock = Clock::default();
        run_tick(&core, &mut clock).await;
        assert!(core.runs.is_agent_running("planner"));
        assert_eq!(core.engine.lock().unwrap().worker_waits[&id], "計画役の判断待ち");
        assert!(!core.runs.is_task_running(id));
        let current = core.workspace_dir();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !std::fs::read_to_string(current.join("received")).unwrap_or_default().contains("書店の在庫差を調べる") {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        let (err, plan) = test_call(&core, McpScope::Agent("planner".into()), "plan_task",
            json!({"id":id,"stages":["implementation"],"outcome":"帳簿と実在庫の差を把握できる"})).await;
        assert!(!err, "{plan}");
        std::fs::write(current.join("finish"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.runs.is_agent_running("planner") {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        run_tick(&core, &mut clock).await;
        assert!(core.runs.is_task_running(id));
        run_tick(&core, &mut clock).await;
        let received = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(prompt) = std::fs::read_to_string(cwd.join("received")) && prompt.contains("西側の棚に限定") {
                    break prompt;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await;
        orchestrator::stop_task(&core, id, None).await.unwrap();
        let prompt = received.unwrap();
        assert_eq!(prompt.matches("西側の棚に限定").count(), 1);
        assert!(prompt.contains("帳簿と実在庫の差を把握できる"));
        assert_eq!(core.store.list_events(id, 30).unwrap().iter().filter(|e| e.kind == PLAN_ASKED).count(), 1);
        assert!(queued_work(&core).is_empty() && queued(&core, "planner").is_empty());
    }

    #[tokio::test]
    async fn pushed_arrival_never_overrides_a_human_or_an_approval() {
        use crate::models::{Approval, ApprovalStatus};
        let (core, _) = core_with_sink();
        planning_flow(&core, false);
        let id = undecided(&core, "在庫を照合").id;
        push_task(&core, id, "西側の棚に限定", None).await.unwrap();
        let expected = prompts::push_instructions("西側の棚に限定");
        let mut clock = Clock::default();
        let task = || core.store.get_task(id).unwrap().unwrap();
        run_tick(&core, &mut clock).await;
        assert_eq!(task().status, TaskStatus::Todo, "自動実行がオフなら計画を催促しない");
        core.store.insert_approval(&Approval {
            id:"check".into(), task_id:Some(id), requester:"worker".into(), tool_name:"Read".into(), input:json!({}),
            summary:"在庫の確認".into(), status:ApprovalStatus::Pending, created_at:now_rfc3339(), decided_at:None,
        }).unwrap();
        agent_on(&core);
        run_tick(&core, &mut clock).await;
        assert_eq!(task().status, TaskStatus::Todo);
        assert_eq!(instructions(&core, id), expected);
        core.store.set_approval_status("check", ApprovalStatus::Denied).unwrap();
        run_tick(&core, &mut clock).await;
        assert_eq!(task().needs.as_deref(), Some(prompts::PLAN_NO_PLANNER));
        assert!(!core.store.board_cards().unwrap()[0].queued, "本人が段階を決めるまでは本人の判断待ち");
        run_tick(&core, &mut clock).await;
        assert_eq!(task().status, TaskStatus::NeedsYou);
        assert_eq!(core.store.count_events_since_progress(id, "handoff", "").unwrap(), 1);
        assert_eq!(instructions(&core, id), expected);
        phases::set_plan(&core, id, vec![], None, "利用者").unwrap();
        run_tick(&core, &mut clock).await;
        assert!(core.store.board_cards().unwrap()[0].queued);
        assert_eq!(instructions(&core, id), expected);
    }

    #[tokio::test]
    async fn pushed_arrival_waits_for_the_planner_answer_and_handles_no_result() {
        let (core, _) = core_with_sink();
        planning_flow(&core, true);
        agent_on(&core);
        let id = undecided(&core, "在庫を確認").id;
        push_task(&core, id, "西側の棚に限定", None).await.unwrap();
        let mut clock = Clock::default();
        run_tick(&core, &mut clock).await;
        accept_for_planning(&core, id);
        let task = || core.store.get_task(id).unwrap().unwrap();
        ask_human_to_plan(&core, &task(), &prompts::plan_failed("どの棚ですか")).unwrap();
        assert!(!core.store.board_cards().unwrap()[0].queued);
        // 計画役の終了を拾う前の返事を、古い依頼の結果なしと取り違えない。
        orchestrator::reply_to_task(&core, id, "文庫の棚".into()).await.unwrap();
        run_tick(&core, &mut clock).await;
        run_tick(&core, &mut clock).await;
        assert_eq!(task().status, TaskStatus::Todo);
        accept_for_planning(&core, id);
        run_tick(&core, &mut clock).await;
        assert_eq!(task().needs.as_deref(), Some(prompts::PLAN_UNDECIDED));
        assert!(!core.store.board_cards().unwrap()[0].queued);
        assert_eq!(instructions(&core, id), prompts::push_instructions("西側の棚に限定"));
    }

    #[tokio::test]
    async fn a_new_task_without_stages_goes_to_the_planner_first_and_starts_once_decided() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let t = undecided(&core, "通知の文言を直す");
        let decided = stuck(&core, "返信する", TaskStatus::Todo, Executor::Background);
        // 段階が決まっているチケットはそのまま着手へ、未決定のチケットは計画役へ（実行役には流さない）
        look_at_new_tasks(&core).await;
        assert_eq!(queued_work(&core), vec![(decided.id, "worker".to_string())]);
        assert_eq!(queued(&core, "planner").iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![t.id]);
        // 計画役に渡る前に何度流れても、1件のまま・人にも回さない
        look_again(&core).await;
        assert_eq!(queued(&core, "planner").len(), 1);
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Todo);

        // 計画役が plan_task で決めた（mcp の道具と同じ道）
        core.agent_queue.lock().unwrap().clear();
        let types = core.store.get_settings().unwrap().phase_rules;
        let plan = phases::resolve_plan(&types, &[], serde_json::from_value(json!([{ "label": "直す", "acceptance": [{ "title": "直っている" }] }, "review"])).unwrap()).unwrap();
        phases::set_plan(&core, t.id, plan, None, "計画役").unwrap();
        // 計画役が終わると、渡してあったチケットが出口から流れ、決まったチケットは着手へ入る
        core.agent_given.lock().unwrap().insert("planner".into(), vec![t.id]);
        let wf = engine_workflow(&core).unwrap();
        agents_done(&core, &wf, Sw::read(&core).unwrap()).await.unwrap();
        assert_eq!(queued_work(&core), vec![(t.id, "worker".to_string()), (decided.id, "worker".to_string())], "ボードの並び順");
        assert!(core.agent_given.lock().unwrap().is_empty(), "出口から流すのは1回だけ");
        // もう一度流れても同じ（二重に入れない）。計画役にはもう渡さない
        look_again(&core).await;
        assert_eq!(queued_work(&core), vec![(t.id, "worker".to_string()), (decided.id, "worker".to_string())], "ボードの並び順");
        assert!(queued(&core, "planner").is_empty());
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn a_task_the_planner_left_undecided_goes_to_the_human_not_to_the_worker() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), "sleep 5");
        crate::mcp::serve(core.clone()).await.unwrap();
        agent_on(&core);
        let t = undecided(&core, "何かいい感じにする");
        look_at_new_tasks(&core).await;
        // 計画役を起こすと、渡したチケットに印が付く
        let wf = engine_workflow(&core).unwrap();
        let planner = wf.node("planner").unwrap();
        let items = core.agent_queue.lock().unwrap().remove("planner").unwrap();
        assert!(run_one(&core, planner, &items).unwrap());
        assert_eq!(core.store.count_events_since_progress(t.id, PLAN_ASKED, "").unwrap(), 1);
        // 計画役が動いている間は、渡し直さない・人にも回さない（今まさに決めているかもしれない）
        assert!(core.runs.is_agent_running("planner"));
        look_again(&core).await;
        assert!(queued(&core, "planner").is_empty());
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Todo);
        // その間に来た新着は、捨てずに計画役の順番待ちに入れる
        let next = undecided(&core, "検索を速くする");
        look_at_new_tasks(&core).await;
        assert_eq!(queued(&core, "planner").iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![next.id]);
        // 待つ間に人が段階を決めたら、計画役を起こさない
        phases::set_plan(&core, next.id, vec![], None, "利用者").unwrap();
        let waiting = core.agent_queue.lock().unwrap().remove("planner").unwrap();
        core.runs.end_agent("planner");
        assert!(!run_one(&core, planner, &waiting).unwrap());
        core.store.update_task(next.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        // 計画役が決めずに終わった: 黙って段階なしにせず、人に回す。実行役へは流さない
        assert_eq!(core.agent_given.lock().unwrap().get("planner"), Some(&vec![t.id]), "起こした時に、渡したチケットを覚えている");
        agents_done(&core, &wf, Sw::read(&core).unwrap()).await.unwrap();
        let asked = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!((asked.status, asked.needs.as_deref(), asked.plan.clone()), (TaskStatus::NeedsYou, Some(prompts::PLAN_UNDECIDED), None));
        assert!(queued_work(&core).is_empty() && queued(&core, "planner").is_empty());
        look_again(&core).await;
        assert!(queued(&core, "planner").is_empty(), "人に回したチケットは、もう新着ではない");

        // 人が詳細パネルで段階を決めると、新着に戻って着手へ流れる
        phases::set_plan(&core, t.id, vec![], None, "利用者").unwrap();
        let back = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!((back.status, back.needs, back.plan), (TaskStatus::Todo, None, Some(vec![])));
        look_at_new_tasks(&core).await;
        assert_eq!(queued_work(&core), vec![(t.id, "worker".to_string())]);
    }

    /// 計画役の質問に人が返事をすると、質問と返事がチケットに残り、計画役がもう一度決める
    #[tokio::test]
    async fn an_answer_to_the_planners_question_goes_back_to_the_planner() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), "sleep 5");
        crate::mcp::serve(core.clone()).await.unwrap();
        agent_on(&core);
        let t = undecided(&core, "例の画面を直す");
        core.store.add_event(t.id, PLAN_ASKED, "計画役が段階を決める").unwrap();
        ask_human_to_plan(&core, &t, &prompts::plan_failed("どの画面ですか")).unwrap();
        assert!(orchestrator::reply_to_task(&core, t.id, " ".into()).await.is_err());
        let back = orchestrator::reply_to_task(&core, t.id, "注文一覧です".into()).await.unwrap();
        assert_eq!((back.status, back.needs.clone(), back.plan.clone()), (TaskStatus::Todo, None, None));
        assert!(back.detail.ends_with("## 着手前の質問と利用者の返事\n質問: どの画面ですか\n\n返事: 注文一覧です"), "{}", back.detail);
        look_at_new_tasks(&core).await;
        assert_eq!(queued(&core, "planner").len(), 1, "人に回し直さず、計画役に渡す");
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Todo);
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn a_crashed_planner_is_told_to_the_human_with_its_reason() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), "echo 'Error: MCP tool not found.' >&2; exit 1");
        crate::mcp::serve(core.clone()).await.unwrap();
        agent_on(&core);
        let t = undecided(&core, "通知の文言を直す");
        look_at_new_tasks(&core).await;
        let wf = engine_workflow(&core).unwrap();
        let items = core.agent_queue.lock().unwrap().remove("planner").unwrap();
        assert!(run_one(&core, wf.node("planner").unwrap(), &items).unwrap());
        for _ in 0..200 {
            if !core.runs.is_agent_running("planner") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        agents_done(&core, &wf, Sw::read(&core).unwrap()).await.unwrap();
        let asked = core.store.get_task(t.id).unwrap().unwrap();
        let needs = asked.needs.unwrap_or_default();
        assert_eq!(asked.status, TaskStatus::NeedsYou);
        assert!(needs.contains("失敗しました: Error: MCP tool not found."), "決められなかったのではなく、落ちたと分かる: {needs}");
        // 人が段階を決めると、新着に戻る
        phases::set_plan(&core, t.id, vec![], None, "利用者").unwrap();
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Todo);
    }

    #[tokio::test]
    async fn the_worker_does_not_start_a_new_task_whose_stages_are_undecided() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let sw = Sw::read(&core).unwrap();
        // Claude Desktop の会話があるチケット（claude が無くても、すぐ促せる）
        let desktop = |title: &str, plan: Option<Vec<crate::models::PhaseRule>>, source: Option<&str>| {
            let t = core
                .store
                .create_task(NewTask { title: title.into(), executor: Some(Executor::Desktop), plan, source: source.map(str::to_string), ..Default::default() })
                .unwrap();
            core.store.update_task(t.id, TaskPatch { session_id: Some("s".into()), ..Default::default() }).unwrap();
            core.store.queue_work(t.id, "worker", "進めて").unwrap();
            t
        };
        let t = desktop("未決定", None, None);
        let wf = engine_workflow(&core).unwrap();
        // 図に計画役がある間は、決まるのを待つ
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 0);
        assert_eq!(queued_work(&core), vec![(t.id, "worker".to_string())]);
        // 決まれば動かす（段階なしと決めても）
        phases::set_plan(&core, t.id, vec![], None, "利用者").unwrap();
        assert_eq!(flush_workers(&core, &wf, sw).await.unwrap(), 1);

        // 計画役の居ない図（前に保存した図）では、待っても決まらないので人に回す
        let u = desktop("未決定2", None, None);
        save(&core, |wf| remove(wf, "planner"));
        let old = engine_workflow(&core).unwrap();
        assert_eq!(flush_workers(&core, &old, sw).await.unwrap(), 0);
        let asked = core.store.get_task(u.id).unwrap().unwrap();
        assert_eq!((asked.status, asked.needs.as_deref()), (TaskStatus::NeedsYou, Some(prompts::PLAN_NO_PLANNER)));
        assert!(queued_work(&core).is_empty());
        // PR のレビュー・修正のチケットは、段階の決まりの外
        desktop("修正", None, Some(gate::SOURCE_FIX));
        assert_eq!(flush_workers(&core, &old, Sw::read(&core).unwrap()).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn a_task_waiting_for_its_review_is_not_resumed_by_the_watch_or_the_pushers() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let t = stuck(&core, "レビュー待ち", TaskStatus::Blocked, Executor::Background);
        let blocker = gate::wait_for_review(&core, t.id, PR_URL).unwrap();
        let t = core.store.update_task(t.id, TaskPatch { blocker: Some(blocker), ..Default::default() }).unwrap();
        let mut watched = BTreeMap::new();
        let fields = task_fields(&core, &t, &watched).unwrap();
        assert_eq!((fields["watching"].as_bool(), fields["watch_met"].as_bool(), fields["planned"].as_bool()), (Some(true), Some(false), Some(true)));
        // PR が閉じても「待っていたことが起きた」にはしない（次の段階へ進めるのは gate::advance_reviewed）
        watched.insert(PR_URL.to_string(), WatchedState { unavailable_count: 0, state: "MERGED".into(), checks: "SUCCESS".into() });
        let fields = task_fields(&core, &t, &watched).unwrap();
        assert_eq!((fields["watching"].as_bool(), fields["watch_met"].as_bool()), (Some(true), Some(false)));
        assert!(!pushable(&core, &t).unwrap());
    }

    #[test]
    fn rules_compare_numbers_flags_text_and_choices() {
        let r = |field: &str, op: &str, value: Value| Rule { field: field.into(), op: op.into(), value };
        assert!(rule_holds(&r("pushes", "lt", json!(2)), Some(&json!(1))));
        assert!(!rule_holds(&r("pushes", "lt", json!(2)), Some(&json!(2))));
        assert!(rule_holds(&r("idle_min", "ge", json!(60)), Some(&json!(60))));
        assert!(!rule_holds(&r("idle_min", "ge", json!(60)), None), "値が無ければ満たさない");
        assert!(rule_holds(&r("paused", "is_false", Value::Null), None), "「でない」は値が無くても満たす");
        assert!(rule_holds(&r("error", "contains", json!("529")), Some(&json!("API Error: 529 Overloaded"))));
        assert!(rule_holds(&r("status", "in", json!(["needs_you", "blocked"])), Some(&json!("blocked"))));
        assert!(rule_holds(&r("status", "not_in", json!(["done"])), Some(&json!("blocked"))));
    }

    #[test]
    fn a_stopped_task_follows_the_saved_workflow() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        // 「チケットが要対応・ブロックになった」を要対応だけにすると、ブロックでは推進役に回らない
        save(&core, |wf| {
            node_mut(wf, "settled").config.insert("statuses".into(), json!(["needs_you"]));
        });
        let blocked = stuck(&core, "ブロック", TaskStatus::Blocked, Executor::Background);
        core.toast("blocked", "x", Some(blocked.id));
        assert_eq!(queued(&core, "pusher"), vec![]);
        let needs = stuck(&core, "要対応", TaskStatus::NeedsYou, Executor::Background);
        core.toast("needs_you", "x", Some(needs.id));
        assert_eq!(queued(&core, "pusher"), vec![(needs.id, "止まったばかり".to_string())]);

        // 条件のルールを差し替える: 再開の上限を 0 回にすると、推進役を通さずに人に回す
        core.agent_queue.lock().unwrap().clear();
        save(&core, |wf| rules(node_mut(wf, "push_cap"), json!([{ "field": "pushes", "op": "lt", "value": 0 }])));
        let t = stuck(&core, "すぐ人へ", TaskStatus::NeedsYou, Executor::Background);
        core.toast("needs_you", "x", Some(t.id));
        assert_eq!(queued(&core, "pusher"), vec![]);
        assert_eq!(core.store.drive_stats("").unwrap().handed_off, 1);

        // 部品を組み替える: タイトルに「急ぎ」を含むチケットは、推進役に回さずに状態を変える
        save(&core, |wf| {
            wf.nodes.push(Node {
                id: "urgent".into(),
                kind: NodeKind::Filter,
                title: "急ぎ".into(),
                config: Map::from_iter([("rules".to_string(), json!([{ "field": "title", "op": "contains", "value": "急ぎ" }]))]),
                x: 0.0,
                y: 0.0,
                enabled: true,
                parent: String::new(),
            });
            wf.nodes.push(Node {
                id: "to_todo".into(),
                kind: NodeKind::TaskAction,
                title: String::new(),
                config: Map::from_iter([("op".to_string(), json!("set_status")), ("status".to_string(), json!("todo")), ("message".to_string(), json!("急ぎなので新着へ"))]),
                x: 0.0,
                y: 0.0,
                enabled: true,
                parent: String::new(),
            });
            wf.edges.retain(|e| e.from != "settled");
            for (from, port, to) in [("settled", "out", "urgent"), ("urgent", "yes", "to_todo"), ("urgent", "no", "pushable")] {
                wf.edges.push(workflow::Edge { from: from.into(), port: port.into(), to: to.into(), to_port: "in".into() });
            }
        });
        let urgent = stuck(&core, "急ぎの返信", TaskStatus::NeedsYou, Executor::Human);
        core.toast("needs_you", "x", Some(urgent.id));
        let u = core.store.get_task(urgent.id).unwrap().unwrap();
        assert_eq!((u.status, u.status_line.as_str()), (TaskStatus::Todo, "急ぎなので新着へ"));
        assert_eq!(queued(&core, "pusher"), vec![]);

        // 線を外すと、その先は動かない
        save(&core, |wf| wf.edges.retain(|e| e.from != "settled"));
        let t = stuck(&core, "線なし", TaskStatus::NeedsYou, Executor::Background);
        core.toast("needs_you", "x", Some(t.id));
        assert_eq!(queued(&core, "pusher"), vec![]);
    }

    #[tokio::test]
    async fn window_reset_preserves_policy_limits_and_does_not_start_early_after_restart() {
        use crate::{env::ClaudeEnv, events::RecordingSink, store::Store};
        let dir = tempfile::tempdir().unwrap();
        let reopen = || Core::new(Store::open(&dir.path().join("orders.db")).unwrap(),
            std::sync::Arc::new(RecordingSink::default()), ClaudeEnv::for_tests(), dir.path().to_owned());
        let core = reopen();
        agent_on(&core);
        save(&core, |wf| {
            rules(node_mut(wf,"transient"),json!([{"field":"transient","op":"is_true"},{"field":"retries","op":"lt","value":1}]));
            node_mut(wf,"retry").config.insert("backoff_min".into(),json!(5));
        });
        let id = stuck(&core,"注文の処理",TaskStatus::Running,Executor::Background).id;
        let now = chrono::Utc::now();
        let expiry = Some(now + chrono::Duration::seconds(20));
        assert!(on_run_error(&core,id,"Usage limit reached",expiry).unwrap());
        let backoff = core.store.queued_work().unwrap().pop().unwrap();
        let at = chrono::DateTime::parse_from_rfc3339(backoff.not_before.as_ref().unwrap()).unwrap();
        assert!(at >= now + chrono::Duration::minutes(5));
        core.store.unqueue_work(id).unwrap();
        assert!(!on_run_error(&core,id,"Usage limit reached",expiry).unwrap());
        let next = stuck(&core,"出荷日の確認",TaskStatus::Running,Executor::Background).id;
        let reset = now + chrono::Duration::minutes(30);
        assert!(on_run_error(&core,next,"HTTP 429",Some(reset)).unwrap());
        drop(core);
        let core = reopen();
        orchestrator::recover_on_startup(&core).unwrap();
        let wf = engine_workflow(&core).unwrap();
        let sw = Sw::read(&core).unwrap();
        let queued = core.store.queued_work().unwrap().pop().unwrap();
        assert_eq!(queued.task_id,next);
        let at = chrono::DateTime::parse_from_rfc3339(queued.not_before.as_ref().unwrap()).unwrap();
        assert_eq!(at,reset);
        flush_workers_at(&core,&wf,sw,at-chrono::Duration::seconds(1)).await.unwrap();
        assert!(core.engine.lock().unwrap().startup_waits.is_empty());
        // テスト環境には実行役を置かない。時刻が来た時だけ起動条件の検査まで進み、予約は残る。
        flush_workers_at(&core,&wf,sw,at).await.unwrap();
        assert!(core.engine.lock().unwrap().startup_waits.contains_key(&next));
        assert!(core.store.claim_work(&queued).unwrap());
        assert!(!core.store.claim_work(&queued).unwrap());
        assert!(!on_run_error(&core,next,"HTTP 429",Some(reset)).unwrap());
        assert!(core.store.queued_work().unwrap().is_empty());
    }

    #[test]
    fn disabled_automation_explains_why_throttled_work_was_not_retried() {
        let (core, _) = core_with_sink();
        core.store.update_settings(crate::models::SettingsPatch {
            onboarding_done:Some(true), autopilot:Some(false), ..Default::default()
        }).unwrap();
        let t = stuck(&core, "注文の処理", TaskStatus::Running, Executor::Background);
        let error = "HTTP 429 Too Many Requests";
        orchestrator::finalize_worker(&core, t.id, orchestrator::Outcome::Error { message:error.into() }).unwrap();
        let after = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!(after.status, TaskStatus::NeedsYou);
        assert!(after.needs.unwrap().contains("自動実行がオフ"));
        assert!(core.store.list_events(t.id, 10).unwrap().iter().any(|e| e.kind == "error" && e.text == error));
        assert!(core.store.list_runs().unwrap().iter().flat_map(|run| &run.steps)
            .any(|step| step.node == "retry" && !step.acted && step.result.contains("自動実行がオフ")));
        assert!(core.store.queued_work().unwrap().is_empty());
    }

    #[test]
    fn errors_are_retried_only_as_the_workflow_says() {
        let (core, _) = core_with_sink();
        agent_on(&core);
        let t = stuck(&core, "混雑", TaskStatus::Running, Executor::Background);
        save(&core, |wf| {
            rules(node_mut(wf, "transient"), json!([{ "field": "transient", "op": "is_true" }, { "field": "retries", "op": "lt", "value": 1 }]));
            node_mut(wf, "retry").config.insert("backoff_min".into(), json!(5));
        });
        assert!(on_run_error(&core, t.id, "API Error: 529 Overloaded", None).unwrap());
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status_line, "5分後にやり直す");
        assert!(!on_run_error(&core, t.id, "API Error: 529 Overloaded", None).unwrap(), "1回使い切ったら人に回す");
        assert!(!on_run_error(&core, t.id, "boom", None).unwrap(), "一時的でないエラーはやり直さない");
        // エラー文で分ける条件にも差し替えられる
        core.store.add_event(t.id, "note", "自分: もう一度").unwrap();
        save(&core, |wf| rules(node_mut(wf, "transient"), json!([{ "field": "error", "op": "contains", "value": "boom" }])));
        assert!(on_run_error(&core, t.id, "boom", None).unwrap());
        save(&core, |wf| remove(wf, "run_error"));
        assert!(!on_run_error(&core, t.id, "API Error: 529 Overloaded", None).unwrap(), "きっかけが無ければ引き受けない");
    }

    #[tokio::test]
    async fn a_request_needs_its_trigger_and_waits_while_the_agent_runs() {
        let (core, _) = core_with_sink();
        save(&core, |wf| remove(wf, "requested"));
        let err = request_collect(&core).await.unwrap_err();
        assert!(err.to_string().contains("「チャットで収集を頼まれた」のきっかけがありません"), "{err}");
        core.store.set_workflow(None).unwrap();
        assert!(core.runs.try_begin_agent("collector"));
        assert!(!request_collect(&core).await.unwrap(), "動いている間は起こさず、ためておく（自動実行が OFF でも依頼は受ける）");
        let q = core.agent_queue.lock().unwrap();
        assert!(q["collector"].iter().any(|i| i.manual && i.note == prompts::DEFAULT_NOTE_REQUESTED));
    }

    #[tokio::test]
    async fn agents_skip_tasks_that_are_already_running_or_done() {
        let (core, _) = core_with_sink();
        let wf = workflow::default_workflow();
        let pusher = wf.node("pusher").unwrap();
        let t = stuck(&core, "終わった", TaskStatus::Done, Executor::Background);
        let item = task_item(&core, &t, "止まったばかり", &BTreeMap::new()).unwrap();
        assert!(!run_one(&core, pusher, &[item]).unwrap(), "渡すチケットが無ければ起こさない");
        assert_eq!(core.store.count_events_since_progress(t.id, "drive", "").unwrap(), 0);
    }
}
