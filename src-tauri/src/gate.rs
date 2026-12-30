//! 自分が作った open PR のマージ前確認（レビュー）の部品。担当: Agent B（claude engine）
//! マージしてよい = アウトカムを満たす根拠があり、このままリリースしても障害を起こさないと説明できる。
//! いつレビューさせ、結論をどう扱うかはオートメーションの図（workflow.rs の既定の図）が決める。ここにあるのは図から呼ぶ操作と、
//! 図に流す出来事の見つけ方だけ。
//! - review: PR の今の head でレビューのチケットを始める（無ければ作る）。作った役・直した役と、確かめる役を分けるため毎回新しい会話で始める
//! - fix: レビューの指摘を修正のチケットにして任せる（settings.desktop_sessions が ON なら Claude Desktop、OFF なら background）
//! - close_pr: マージ・クローズされた PR のレビューと修正のチケットを閉じる
//! - finished_fixes / finished_reviews: 修正のチケットが終わった・レビューのチケットが結論を出して終わったことを、1回ずつ図に流す
//!
//! - 確認役が確かめる項目は、その PR を出したチケットの段階の並び（Task.plan）にある、確認役の段階（verifier=reviewer）の受け入れ要件。
//!   PR を出したチケットが見つからない・段階がまだ決まっていない・段階を踏まないチケットの時は、設定の段階の型のうち最初の確認役の型。
//!   段階を踏むチケットで、並びに確認役の段階が無いものの PR はレビューしない（その仕事はレビューを踏まないと決めた）。
//!   チケットが PR を報告するのは PR が見えた後のことが多いので、後から分かった時にそろえる（reconcile_reviews）。
//!   使う段階は、レビューのチケットが自分の plan として持つ（submit_pr_check と画面はそれを読む）
//! - 項目ごとの結果は submit_pr_check で出す。マージ可否は Belph が項目から決める。結果は Belph の画面で見る（PR には書かない）
//! - 並びの途中に確認役の段階があるチケットは、そこで「レビュー待ち」で止まる（mcp の report が止める）。レビューが通ったら
//!   advance_reviewed が次の段階へ進めて再開させる。これは段階の決まり（受け入れ要件と同じ）なので、図ではなくここに置く
//!
//! 動かすかは自動実行のスイッチで決まる。PR レビューだけを止めるのは、図の「PR レビューを回す」を無効にする

use crate::checklist;
use crate::desktop::{self, Brief};
use crate::models::{CheckStatus, ChecksView, DevPhase, Executor, GateInfo, NewTask, PhaseRule, PrCheck, PrGate, PrLink, Task, TaskCheck, TaskPatch, TaskStatus, Watch, WatchUntil};
use crate::orchestrator::clip;
use crate::prompts;
use crate::state::{Core, SharedCore};
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const VERDICT_OK: &str = "マージ可";
pub const VERDICT_FIX: &str = "要修正";
pub const SOURCE_GATE: &str = "pr_gate";
pub const SOURCE_FIX: &str = "pr_fix";
/// PR が閉じた時に確認・修正のチケットへ書く結果（factory.ts の PR_CLOSED と同じ文言）
pub const PR_CLOSED: &str = "PR はマージかクローズされました";
/// 人が検品のチケットを手で完了にした時の結果。「マージ可」で始めて工場ではマージ可に並べる。
/// この head では差し戻さず、新しい push が来たら確認し直す（factory.ts の verdictOf が ok と読む）
pub const MANUAL_OK: &str = "マージ可（人が判断）。手動で完了にしました";
/// 確認が修正の push を待つ時の blocker の書き出し。これ以外の blocked は人が保留にしたもの
pub(crate) const FIX_WAIT_PREFIX: &str = "修正待ち: ";
/// 並びの途中の確認役の段階で、PR のレビューが通るのを待つチケットの blocker の書き出し（Belph が付ける）
pub const REVIEW_WAIT_PREFIX: &str = "レビュー待ち: ";

/// 人が保留にした確認（修正待ち以外の理由で blocked）。再開の指示があるまで動かさない
fn is_held(task: &Task) -> bool {
    task.status == TaskStatus::Blocked && !task.blocker.as_deref().unwrap_or("").starts_with(FIX_WAIT_PREFIX)
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenPr {
    pub url: String,
    pub title: String,
    pub number: i64,
    /// owner/name
    pub repo: String,
    /// リポジトリ名（ローカルの clone を探すのに使う）
    pub name: String,
    pub head_sha: String,
}

impl OpenPr {
    fn label(&self) -> String {
        format!("{}#{}", self.name, self.number)
    }

    /// レビューのタスクの題名。PR 画面で見分けられるよう、番号の後に PR のタイトルを付ける。
    /// 題名が変わったチケットは、次にレビューさせる時にこの形に付け直す
    fn gate_title(&self) -> String {
        format!("レビュー {} {}", self.label(), self.title).trim_end().to_string()
    }
}

/// レビュー・修正のチケットが扱う PR の URL（修正のチケットは「#belph-fix-回」を除く）
pub fn pr_url_of(task: &Task) -> Option<String> {
    if task.source != SOURCE_GATE && task.source != SOURCE_FIX {
        return None;
    }
    let url = task.source_url.as_deref()?;
    Some(url.split('#').next().unwrap_or(url).to_string())
}

/// PR の今の head でレビューを始める（レビューのチケットが無ければ作る）。始めたらレビューのチケットの id
/// 人が取り下げた・保留にしたレビュー、レビュー中・修正中、同じ head を確認済み（修正を待っていない）なら何もしない
pub fn review(core: &Core, pr: &OpenPr) -> Result<Option<i64>> {
    // 確かめる項目を持つ段階が無ければ、レビューは作らない・始めない
    let Some((stage, from_builder)) = review_stage_for(core, &pr.url)? else { return Ok(None) };
    let existing = match core.store.get_pr_gate(&pr.url)? {
        Some(g) => core.store.get_task(g.task_id)?.map(|t| (g, t)),
        None => None,
    };
    let (mut gate, task) = match existing {
        Some(found) => found,
        None => {
            let t = create_gate_task(core, pr, &stage)?;
            let g = PrGate {
                pr_url: pr.url.clone(),
                task_id: t.id,
                checked_sha: None,
                fix_task_id: None,
                rounds: 0,
                check_after: 0,
                judged: false,
                fix_seen: false,
            };
            core.store.save_pr_gate(&g)?;
            (g, t)
        }
    };
    // PR のタイトルが変わった・タイトルを付ける前に作ったチケットも、今のタイトルに揃える
    if task.title != pr.gate_title() {
        core.store.update_task(task.id, TaskPatch { title: Some(pr.gate_title()), ..Default::default() })?;
    }
    if task.status == TaskStatus::Dropped || is_held(&task) || core.runs.is_task_running(task.id) {
        return Ok(None);
    }
    // 確認は裏で回す（Desktop に移された確認のチケットは自動で着手されなくなるので戻す）
    if task.status == TaskStatus::Todo && task.executor != Executor::Background {
        core.store.update_task(task.id, TaskPatch { executor: Some(Executor::Background), ..Default::default() })?;
    }
    let fix = gate.fix_task_id.and_then(|f| core.store.get_task(f).ok().flatten());
    // 修正役が作業中なら、途中の push で確認し直さない（終わったら出来事「PR の修正が終わった」から確認し直す）
    if fix.as_ref().is_some_and(|f| f.status == TaskStatus::Running || core.desktop.is_sending(f.id)) {
        return Ok(None);
    }
    let short = &pr.head_sha[..pr.head_sha.len().min(7)];
    let event = if gate.checked_sha.as_deref() != Some(pr.head_sha.as_str()) {
        format!("head {short} を確認する")
    } else {
        match (gate.fix_task_id, &fix) {
            // PR 本文の更新・レビューへの返信だけの修正は push が無い。同じ head で確認し直す
            (Some(id), Some(f)) if f.status.is_closed() => format!("修正 #{id} の後、head {short} を確認し直す"),
            (Some(id), None) => format!("修正 #{id} が見つからないので、head {short} を確認し直す"),
            // PR を出したチケットが後から分かった（チケットが PR を報告するより先に、設定の型でレビューを始めていた）。そのチケットの段階で確認し直す
            _ if from_builder && task.stages() != std::slice::from_ref(&stage) => format!("PR を出したチケットの段階「{}」の項目で、head {short} を確認し直す", stage.label),
            _ => return Ok(None),
        }
    };
    if let Some(f) = fix.filter(|f| !f.status.is_closed()) {
        let why = format!("新しい head {short} を確認し直すので、この修正は閉じた");
        core.store.update_task(
            f.id,
            TaskPatch { status: Some(TaskStatus::Done), result: Some(why.clone()), needs: Some(String::new()), ..Default::default() },
        )?;
        core.store.add_event(f.id, "result", &why)?;
    }
    // push の無い修正の後は、コードが同じなので、前の確認で ng だった項目だけを確かめ直させる
    let previous = if gate.fix_task_id.is_some() && gate.checked_sha.as_deref() == Some(pr.head_sha.as_str()) && task.stages() == std::slice::from_ref(&stage) {
        current_check(core, &gate, task.id)?
    } else {
        None
    };
    recheck(core, &mut gate, task.id, pr, &stage, previous.as_ref(), &event)?;
    core.emit_tasks();
    Ok(Some(task.id))
}

/// 確認のチケットを PR の今の head で新しく始め直す
fn recheck(core: &Core, gate: &mut PrGate, task_id: i64, pr: &OpenPr, stage: &PhaseRule, previous: Option<&PrCheck>, event: &str) -> Result<()> {
    let short = &pr.head_sha[..pr.head_sha.len().min(7)];
    core.store.update_task(
        task_id,
        TaskPatch {
            // 確かめる項目（PR を出したチケットの段階）が変わったら次の確認から効くよう、指示と段階を作り直す
            detail: Some(gate_detail(core, pr, stage, previous)?),
            plan: Some(vec![stage.clone()]),
            phase: Some(Some(stage.phase)),
            status: Some(TaskStatus::Todo),
            executor: Some(Executor::Background),
            // 前の確認の会話を引き継がない（新しい目で見る）
            session_id: Some(String::new()),
            status_line: Some(format!("head {short} の確認待ち")),
            needs: Some(String::new()),
            blocker: Some(String::new()),
            result: Some(String::new()),
            activity: Some(String::new()),
            ..Default::default()
        },
    )?;
    core.store.add_event(task_id, "status", event)?;
    gate.checked_sha = Some(pr.head_sha.clone());
    gate.fix_task_id = None;
    gate.judged = false;
    gate.fix_seen = false;
    // 同じ head でも、前の確認のチェックリストの結果は使わない
    gate.check_after = core.store.latest_pr_check(task_id)?.map_or(0, |c| c.id);
    core.store.save_pr_gate(gate)
}

/// マージ・クローズされた PR のレビューと修正のチケットを閉じる。閉じたらレビューのチケットの id。
/// 人の確認が残っていれば、閉じる前に別のチケットにして残す
pub fn close_pr(core: &Core, url: &str) -> Result<Option<i64>> {
    let Some(g) = core.store.get_pr_gate(url)? else { return Ok(None) };
    keep_human_checks(core, &g)?;
    close_task(core, g.task_id, PR_CLOSED)?;
    if let Some(f) = g.fix_task_id {
        close_task(core, f, PR_CLOSED)?;
    }
    core.emit_tasks();
    Ok(Some(g.task_id))
}

/// PR の最後の確認に残った「人の確認」を、人が担当する1件のチケットにする（1つの PR に1回だけ）。
/// 人がレビューのチケットを手で完了にした・取り下げた時は、人が見て決めたので作らない
fn keep_human_checks(core: &Core, g: &PrGate) -> Result<()> {
    let Some(gate_task) = core.store.get_task(g.task_id)? else { return Ok(()) };
    if gate_task.status == TaskStatus::Dropped || gate_task.result.as_deref() == Some(MANUAL_OK) {
        return Ok(());
    }
    let Some(check) = core.store.latest_pr_check(g.task_id)? else { return Ok(()) };
    let left: Vec<_> = check.items.iter().filter(|i| i.status == CheckStatus::Human).collect();
    let source_url = format!("{}#belph-human", g.pr_url);
    if left.is_empty() || core.store.find_task_by_source_url(&source_url)?.is_some() {
        return Ok(());
    }
    let label = parse_pr_url(&g.pr_url).map_or_else(|| g.pr_url.clone(), |(_, name, n)| format!("{name}#{n}"));
    let titles = left.iter().map(|i| i.title.as_str()).collect::<Vec<_>>().join(" / ");
    let needs = format!("閉じた PR に人の確認が残っています: {titles}");
    let t = core.store.create_task(NewTask {
        title: format!("人の確認 {label}"),
        detail: prompts::human_checks_detail(&g.pr_url, &check.head, &left),
        status: Some(TaskStatus::NeedsYou),
        executor: Some(Executor::Human),
        needs: Some(needs.clone()),
        source: Some("followup".into()),
        source_url: Some(source_url),
        cwd: gate_task.cwd.clone(),
        plan: Some(vec![]),
        ..Default::default()
    })?;
    core.store.add_event(t.id, "created", &format!("#{} の確認で、人の確認が残っていた", g.task_id))?;
    // 初めから人のもの（推進役に回さない）
    core.store.add_event(t.id, "handoff", &needs)?;
    core.toast("needs_you", format!("#{} {needs}", t.id), Some(t.id));
    Ok(())
}

/// 検品のチケットに着手する直前に呼ぶ（orchestrator::start_task）。確認は毎回新しい会話で始めるので、
/// それより前に出たチェックリストの結果は今の確認として数えない（中断・人が新着に戻した後に、古い会話が前の結論を
/// 出し直して終わるのを防ぐ）
pub fn begin_fresh_check(core: &Core, task: &Task) -> Result<()> {
    let Some(mut g) = task.source_url.as_deref().map(|u| core.store.get_pr_gate(u)).transpose()?.flatten() else { return Ok(()) };
    if g.task_id != task.id {
        return Ok(());
    }
    g.check_after = core.store.latest_pr_check(task.id)?.map_or(0, |c| c.id);
    core.store.save_pr_gate(&g)
}

/// 終わった PR のチケットを閉じる。動いている最中なら、終わった時（finished_reviews・review）に閉じる
/// 「マージ可」で終わっていた確認も閉じた印を付ける（付けないと工場に「マージ可」のまま残る）
fn close_task(core: &Core, id: i64, why: &str) -> Result<()> {
    let Some(t) = core.store.get_task(id)? else { return Ok(()) };
    let already = t.status == TaskStatus::Dropped || (t.status == TaskStatus::Done && t.result.as_deref() == Some(why));
    if already || core.runs.is_task_running(id) {
        return Ok(());
    }
    let patch = TaskPatch {
        status: Some(TaskStatus::Done),
        result: Some(why.into()),
        needs: Some(String::new()),
        blocker: Some(String::new()),
        activity: Some(String::new()),
        ..Default::default()
    };
    core.store.update_task(id, patch)?;
    core.store.add_event(id, "result", why)?;
    Ok(())
}

/// その PR のレビューで確かめる段階と、それが PR を出したチケットの段階か。
/// PR を出したチケットが段階を踏むチケットなら、その並びにある確認役の段階（無ければ None: その仕事はレビューを踏まないと決めた）。
/// 出したチケットが無い・段階が未決定・段階を踏まないチケットなら、設定の型のうち最初の確認役の型（型にも無ければ None）
fn review_stage_for(core: &Core, pr_url: &str) -> Result<Option<(PhaseRule, bool)>> {
    let tasks = core.store.list_tasks(None, true)?;
    if let Some(plan) = builder_of(core, &tasks, pr_url)?.map(|t| t.stages()).filter(|p| !p.is_empty()) {
        return Ok(crate::phases::review_stage(plan).cloned().map(|s| (s, true)));
    }
    Ok(crate::phases::review_type(&core.store.get_settings()?.phase_rules).cloned().map(|s| (s, false)))
}

/// PR を出したチケットが後から分かった時に、レビューをそのチケットの段階にそろえる（10秒ごと。known は最後に見た自分の open PR）。
/// レビューは PR を最初に見た時に始まるが、チケットが PR を報告する（確認役の段階に入る・result に書いて終える）のはその後のことが多い。
/// その間に設定のレビューの型で始めたレビューは、チケットの段階で確認し直す。
/// 始めた・確認し直したレビューのチケットの id を返す
pub fn reconcile_reviews(core: &Core, known: &BTreeMap<String, OpenPr>) -> Result<Vec<i64>> {
    let tasks = core.store.list_tasks(None, true)?;
    let mut out = Vec::new();
    for pr in known.values() {
        let Some(stage) = builder_of(core, &tasks, &pr.url)?.and_then(|b| crate::phases::review_stage(b.stages())) else { continue };
        let aligned = core.store.get_pr_gate(&pr.url)?.is_some_and(|g| tasks.iter().any(|t| t.id == g.task_id && t.stages() == std::slice::from_ref(stage)));
        if !aligned && let Some(id) = review(core, pr)? {
            out.push(id);
        }
    }
    Ok(out)
}

fn create_gate_task(core: &Core, pr: &OpenPr, stage: &PhaseRule) -> Result<Task> {
    let settings = core.store.get_settings()?;
    let cwd = local_repo(&core.env.home, settings.default_cwd.as_deref(), &pr.name);
    let t = core.store.create_task(NewTask {
        title: pr.gate_title(),
        detail: gate_detail(core, pr, stage, None)?,
        executor: Some(Executor::Background),
        source: Some(SOURCE_GATE.into()),
        source_url: Some(pr.url.clone()),
        cwd: cwd.map(|p| p.to_string_lossy().into_owned()),
        // レビューのチケットが踏むのは、確認役の段階1つ
        phase: Some(stage.phase),
        plan: Some(vec![stage.clone()]),
        ..Default::default()
    })?;
    core.store.add_event(t.id, "created", &format!("PR のマージ前確認: {}", pr.title))?;
    Ok(t)
}

/// 確認役への指示（その PR に当てはまる項目つき）
fn gate_detail(core: &Core, pr: &OpenPr, stage: &PhaseRule, previous: Option<&PrCheck>) -> Result<String> {
    let items = checklist::applicable(&stage.acceptance, &pr.repo, &pr.name);
    Ok(prompts::pr_gate_detail(pr, builder_outcome(core, &pr.url)?.as_deref(), &core.store.get_settings()?.work_profile, &items, previous))
}

/// https://github.com/<owner>/<name>/pull/<n> → (owner/name, name, n)
pub(crate) fn parse_pr_url(url: &str) -> Option<(String, String, i64)> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let (owner, name, pull, n) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let n = n.split(['#', '?']).next()?.parse().ok()?;
    (pull == "pull" && !owner.is_empty() && !name.is_empty()).then(|| (format!("{owner}/{name}"), name.to_string(), n))
}

/// PR を作ったチケット（出どころか成果に PR の URL がある）の内容。作った時のアウトカムとして確認役に渡す
fn builder_outcome(core: &Core, pr_url: &str) -> Result<Option<String>> {
    let tasks = core.store.list_tasks(None, true)?;
    Ok(builder_of(core, &tasks, pr_url)?.map(|t| format!("#{} {}\n{}", t.id, t.title, t.detail.trim())))
}

/// PR のレビュー・修正のチケットか
pub fn is_gate_or_fix(t: &Task) -> bool {
    t.source == SOURCE_GATE || t.source == SOURCE_FIX
}

/// PR を作ったチケット: 確認役の段階に入る時にその PR を出したと報告したチケット。無ければ、レビュー・修正でないチケットのうち、
/// 出どころか成果に PR の URL があるもの（並び順で最初の1件）
fn builder_of<'a>(core: &Core, tasks: &'a [Task], pr_url: &str) -> Result<Option<&'a Task>> {
    let mut candidates = tasks.iter().filter(|t| t.source != SOURCE_GATE && t.source != SOURCE_FIX);
    if let Some(id) = core.store.task_of_pr(pr_url)?
        && let Some(t) = candidates.clone().find(|t| t.id == id)
    {
        return Ok(Some(t));
    }
    Ok(candidates.find(|t| t.source_url.as_deref() == Some(pr_url) || t.result.as_deref().is_some_and(|r| r.contains(pr_url))))
}

/// チケットが出した PR のレビューが通ったか（並びの確認役の段階を通してよいか）。
/// レビューのチケットが終わっていて、今の head の項目が全て ok（人の確認が残る項目も無い）か、人が手で完了にした。
/// PR のレビューが無い（スイッチが OFF・まだ見ていない）なら通っていない
pub fn review_passed(core: &Core, task: &Task) -> Result<bool> {
    let tasks = core.store.list_tasks(None, true)?;
    for g in core.store.list_pr_gates()? {
        if builder_of(core, &tasks, &g.pr_url)?.is_none_or(|b| b.id != task.id) {
            continue;
        }
        let Some(gate_task) = tasks.iter().find(|t| t.id == g.task_id) else { continue };
        if gate_task.status != TaskStatus::Done {
            continue;
        }
        let result = gate_task.result.as_deref().unwrap_or("");
        if result == MANUAL_OK || current_check(core, &g, gate_task.id)?.is_some_and(|c| c.items.iter().all(|i| i.status == CheckStatus::Ok)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// チケットを、確認役の段階で PR のレビュー待ちにする時の止め方（blocker と、PR が閉じるのの見張り）。
/// レビューが通るか PR がマージされたら、advance_reviewed が次の段階へ進める
/// （自動実行が OFF でも、Belph の外でマージされれば進む。待ったまま止まり続けないように）
pub fn wait_for_review(core: &Core, task_id: i64, pr_url: &str) -> Result<String> {
    core.store.set_task_pr(task_id, pr_url)?;
    core.store.set_watch(task_id, Some(&Watch { url: pr_url.to_string(), until: WatchUntil::Closed }))?;
    Ok(format!("{REVIEW_WAIT_PREFIX}{pr_url} を別の確認役が確かめています。通ったら Belph が次の段階へ進めます"))
}

/// レビュー待ちで止まっているチケットを、今の状態から先へ進める（10秒ごと）。動かしたチケットの id を返す。
/// - レビューが通った・PR がマージされた: 確認役の段階の次へ進めて、実行役に再開させる。後ろに段階が無ければ完了にする
/// - PR がマージされずにクローズされた: 人に回す（通ったことにしない）
/// - 待っている間に、人・秘書・推進役が段階を決め直した・今の段階を動かした: 待つのをやめて、実行役に再開させる
///
/// 出来事ではなく今の状態で決める（チケットが確認役の段階に入る前にレビューが済んでいた・人がレビューを手で完了にした・
/// Belph の外でマージされた、のどれでも進む）。報告したばかりの実行役がまだ動いているチケットは、止まってから動かす
pub fn advance_reviewed(core: &Core) -> Result<Vec<i64>> {
    use crate::models::Verifier;
    let mut moved = Vec::new();
    let watched = core.store.get_automaton()?.watched;
    for t in core.store.list_tasks(Some(&[TaskStatus::Blocked]), false)? {
        if !t.blocker.as_deref().unwrap_or("").starts_with(REVIEW_WAIT_PREFIX) || is_gate_or_fix(&t) || core.runs.is_task_running(t.id) {
            continue;
        }
        let plan = t.stages();
        let resume = |why: &str, ins: &str| -> Result<()> {
            core.store.set_watch(t.id, None)?;
            core.store.update_task(t.id, TaskPatch { blocker: Some(format!("{why}ので、実行役の再開待ち")), ..Default::default() })?;
            crate::automaton::queue_resume(core, t.id, ins)
        };
        let Some(at) = t.phase.and_then(|p| crate::phases::index_of(plan, p)).filter(|i| plan[*i].verifier == Verifier::Reviewer) else {
            resume("踏む段階が変わった", "待っている間に、このチケットが踏む段階（か今の段階）が変わった。get_task で今の段階と決まり（phaseGuide）を確かめて、続きを進める。")?;
            moved.push(t.id);
            continue;
        };
        let here = &plan[at].label;
        let state = core.store.get_watch(t.id)?.and_then(|w| watched.get(&w.url).map(|s| s.state.clone())).unwrap_or_default();
        let why = if review_passed(core, &t)? {
            "レビューが通った"
        } else if state == "MERGED" {
            "PR がマージされた"
        } else if state == "CLOSED" {
            core.store.set_watch(t.id, None)?;
            needs_you(core, t.id, &format!("「{here}」で待っていた PR が、マージされずにクローズされました。作り直すか、取り下げるかを決めてください"))?;
            moved.push(t.id);
            continue;
        } else {
            continue;
        };
        match plan.get(at + 1) {
            Some(next) => {
                core.store.update_task(t.id, TaskPatch { phase: Some(Some(next.phase)), status_line: Some(format!("{why}。{}へ", next.label)), ..Default::default() })?;
                core.store.add_event(t.id, "phase", &format!("{here} → {}: {why}", next.label))?;
                resume(why, &format!("「{here}」の{why}。段階を「{}」（phase={}）へ進めた。続きを進める。", next.label, next.phase.as_str()))?;
            }
            None => {
                core.store.set_watch(t.id, None)?;
                let result = format!("「{here}」の{why}。踏む段階は全て終わった");
                core.store.update_task(
                    t.id,
                    TaskPatch { status: Some(TaskStatus::Done), result: Some(result.clone()), blocker: Some(String::new()), ..Default::default() },
                )?;
                core.store.add_event(t.id, "result", &result)?;
                core.toast("done", format!("#{} {}", t.id, t.title), Some(t.id));
            }
        }
        moved.push(t.id);
    }
    if !moved.is_empty() {
        core.emit_tasks();
    }
    Ok(moved)
}

/// 画面に出す受け入れ要件の結果: ボードに出るチケットの、実行役が出した結果と、確認役が PR に出した最新の結果。
/// 確認役の結果は、レビューのチケットの、確認役が確かめる段階の結果として渡す。今の確認のものでない（新しい push・確認し直しの途中）なら stale。
/// links はレビューのチケットと、その PR を作った開発のチケットの対応
pub fn checks_view(core: &Core) -> Result<ChecksView> {
    let mut view = ChecksView { checks: core.store.list_board_task_checks()?, links: Vec::new(), gates: Vec::new() };
    let board: BTreeMap<i64, Task> = core.store.list_board_tasks()?.into_iter().map(|t| (t.id, t)).collect();
    let mut all = None;
    let mut observed = None;
    for g in core.store.list_pr_gates()? {
        let Some(task) = board.get(&g.task_id) else { continue };
        let latest = core.store.latest_pr_check(task.id)?;
        let mut check_id = None;
        if let Some(c) = &latest {
            if observed.is_none() {
                observed = Some(core.store.get_automaton()?);
            }
            let stale = !is_current(&g, c) || c.pr_url != g.pr_url || (!task.status.is_closed()
                && !observed.as_ref().is_some_and(|state| matches_observed_head(&g, state)));
            if !stale { check_id = Some(c.id); }
            // レビューのチケットが持つ、確認役の段階の結果として出す
            let phase = crate::phases::review_stage(task.stages()).map(|r| r.phase).or(task.phase).unwrap_or(DevPhase::Review);
            view.checks.extend(c.items.iter().map(|i| TaskCheck {
                task_id: task.id,
                phase,
                id: i.id.clone(),
                title: i.title.clone(),
                status: i.status,
                checked: i.checked.clone(),
                evidence: i.evidence.clone(),
                fix: i.fix.clone(),
                at: c.created_at.clone(),
                head: Some(c.head.clone()),
                stale,
            }));
        }
        view.gates.push(GateInfo {
            task_id: task.id,
            pr_url: g.pr_url.clone(),
            head: g.checked_sha.clone(),
            check_id,
            rounds: g.rounds,
            fix_task_id: g.fix_task_id,
            summary: latest.map(|c| c.summary),
        });
        if all.is_none() {
            all = Some(core.store.list_tasks(None, true)?);
        }
        if let Some(b) = builder_of(core, all.as_deref().unwrap_or_default(), &g.pr_url)? {
            view.links.push(PrLink { task_id: b.id, gate_task_id: task.id });
        }
    }
    Ok(view)
}

/// PR のリポジトリのローカルの clone を、よくある置き場所から探す
pub(crate) fn local_repo(home: &Path, default_cwd: Option<&str>, name: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(d) = default_cwd.map(str::trim).filter(|d| !d.is_empty()) {
        let d = match d.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(d),
        };
        candidates.push(d.join(name));
        if let Some(parent) = d.parent() {
            candidates.push(parent.join(name));
        }
    }
    for base in ["project", "projects", "src", "dev", "work", "repos"] {
        candidates.push(home.join(base).join(name));
    }
    candidates.into_iter().find(|p| p.join(".git").exists())
}

/// マージ可否（チェックリストの結果から決める。結果が無ければ None）
#[derive(Debug, Clone, Copy, PartialEq)]
enum Verdict {
    Ok,
    Fix,
    None,
}

impl Verdict {
    fn as_str(self) -> &'static str {
        match self {
            Verdict::Ok => "ok",
            Verdict::Fix => "fix",
            Verdict::None => "none",
        }
    }
}

/// 今の head に対して確認役が出したチェックリストの結果
fn current_check(core: &Core, g: &PrGate, task_id: i64) -> Result<Option<PrCheck>> {
    Ok(core.store.latest_pr_check(task_id)?.filter(|c| is_current(g, c)))
}

/// 修正中などで再検品を保留していても、既に観測した push・クローズを無視しない。
pub(crate) fn matches_observed_head(g: &PrGate, state: &crate::models::AutomatonState) -> bool {
    state.baselines.is_empty() || state.baselines.values().rev().find_map(|obs| obs.prs.get(&g.pr_url))
        .is_some_and(|pr| g.checked_sha.as_deref() == Some(pr.head_sha.as_str()))
}

/// 結果が今の確認のものか（確認を始め直した後に出て、確認を始めた head に対するもの）
pub(crate) fn is_current(g: &PrGate, c: &PrCheck) -> bool {
    c.id > g.check_after && g.checked_sha.as_deref().is_some_and(|sha| !c.head.is_empty() && (sha.starts_with(&c.head) || c.head.starts_with(sha)))
}

/// チェックリストの結果のうち、status が一致する項目の「題（直すこと／人がすること）」
fn item_lines(c: &crate::models::PrCheck, status: crate::models::CheckStatus) -> String {
    c.items
        .iter()
        .filter(|i| i.status == status)
        .map(|i| match status {
            crate::models::CheckStatus::Ng => format!("{}（{}）", i.title, clip(i.fix.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(""), 120)),
            // 人の出番は、根拠の書き出しではなく人がすることを切らずに出す（確かめて済んだことだけが見えて、何をすれば良いか読めなかった）
            _ => format!("{}: {}", i.title, checklist::human_ask(i).trim()),
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

/// 修正のチケットが終わった（完了・取り下げ・消えた）PR の、レビューのチケットと図に渡す値。出来事「PR の修正が終わった」に流す。
/// 返したものには印を付ける（同じ修正を2回流さない）。
/// Desktop に届く前にアプリが再起動した修正（todo のまま）は、もう一度依頼する
pub fn finished_fixes(core: &SharedCore) -> Result<Vec<(i64, Map<String, Value>)>> {
    let mut out = Vec::new();
    for mut g in core.store.list_pr_gates()? {
        let Some(fix_id) = g.fix_task_id.filter(|_| !g.fix_seen) else { continue };
        let Some(task) = core.store.get_task(g.task_id)? else { continue };
        if task.status == TaskStatus::Dropped || is_held(&task) || task.result.as_deref() == Some(PR_CLOSED) {
            continue;
        }
        let result = match core.store.get_task(fix_id)? {
            Some(f) if f.status == TaskStatus::Done => "done",
            Some(f) if f.status == TaskStatus::Dropped => "dropped",
            None => "dropped",
            Some(f) => {
                if f.status == TaskStatus::Todo && f.executor == Executor::Desktop && !core.desktop.is_sending(f.id) {
                    core.store.add_event(f.id, "status", "依頼が中断していたので、Claude Desktop にもう一度依頼する")?;
                    if let Err(e) = desktop::delegate_in_background(core, f.id, Brief::Start(None)) {
                        needs_you(core, f.id, &format!("Claude Desktop に依頼できませんでした: {e:#}"))?;
                    }
                    core.emit_tasks();
                }
                continue;
            }
        };
        g.fix_seen = true;
        core.store.save_pr_gate(&g)?;
        out.push((task.id, fields(json!({ "fix_result": result, "fix_task": fix_id }))));
    }
    Ok(out)
}

/// 結論を出して終わったレビューのチケットと図に渡す値。出来事「PR のレビューが終わった」に流す。返したものには印を付ける。
/// open は GitHub の変化のノードが最後に見た自分の open PR（URL → head）。見たことが無ければ None。
/// 結論はレビュアーの文章ではなく、提出されたチェックリストの結果から決める（チケットの結論の文もそれに合わせる）。
/// マージしてよいと出たら、直させた回数を0に戻す。レビュー中に閉じた PR のチケットはここで閉じる
pub fn finished_reviews(core: &Core, open: Option<&BTreeMap<String, String>>) -> Result<Vec<(i64, Map<String, Value>)>> {
    let mut out = Vec::new();
    for mut g in core.store.list_pr_gates()? {
        let Some(task) = core.store.get_task(g.task_id)? else { continue };
        // 確認は裏で回す（Desktop に移された確認のチケットは自動で着手されなくなるので戻す）
        if task.status == TaskStatus::Todo && task.executor != Executor::Background {
            core.store.update_task(task.id, TaskPatch { executor: Some(Executor::Background), ..Default::default() })?;
        }
        let result = task.result.as_deref().unwrap_or("");
        // 人が手で完了にしたレビューは、人の判断を優先する
        if task.status != TaskStatus::Done || g.judged || result == PR_CLOSED || result == MANUAL_OK {
            continue;
        }
        if open.is_some_and(|o| !o.contains_key(&g.pr_url)) {
            close_pr(core, &g.pr_url)?;
            continue;
        }
        let check = current_check(core, &g, task.id)?;
        let verdict = match &check {
            Some(c) => {
                let text = checklist::result_text(&c.head, &c.summary, &c.items);
                if result != text {
                    core.store.update_task(task.id, TaskPatch { result: Some(text), ..Default::default() })?;
                }
                if checklist::is_mergeable(&c.items) { Verdict::Ok } else { Verdict::Fix }
            }
            None => Verdict::None,
        };
        if verdict == Verdict::Ok {
            g.rounds = 0;
        }
        g.judged = true;
        core.store.save_pr_gate(&g)?;
        let new_push = open.and_then(|o| o.get(&g.pr_url)).is_some_and(|head| g.checked_sha.as_deref() != Some(head.as_str()));
        let lines = |status| check.as_ref().map(|c| item_lines(c, status)).unwrap_or_default();
        out.push((
            task.id,
            fields(json!({
                "verdict": verdict.as_str(),
                "human_left": check.as_ref().is_some_and(|c| c.items.iter().any(|i| i.status == CheckStatus::Human)),
                "new_push": new_push,
                "rounds": g.rounds,
                "ng_items": lines(CheckStatus::Ng),
                "human_items": lines(CheckStatus::Human),
            })),
        ));
    }
    Ok(out)
}

fn fields(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// レビューの指摘（今の head のチェックリストの ❌）を修正のチケットにして任せ、レビューのチケットを修正待ちにする。作った修正のチケットを返す。
/// 終わったレビューでない・直す項目が無い・修正を頼んで終わりを待っている時は何もしない。
/// background の修正は図の「着手させる」が拾う。Desktop の修正はここで依頼する
pub fn fix(core: &SharedCore, task: &Task) -> Result<Option<Task>> {
    let Some(mut g) = core.store.list_pr_gates()?.into_iter().find(|g| g.task_id == task.id) else { return Ok(None) };
    if task.status != TaskStatus::Done || g.fix_task_id.is_some() {
        return Ok(None);
    }
    let Some(c) = current_check(core, &g, task.id)? else { return Ok(None) };
    if checklist::is_mergeable(&c.items) {
        return Ok(None);
    }
    g.rounds += 1;
    let titles: Vec<String> = c.items.iter().map(|i| i.title.clone()).collect();
    let findings = checklist::findings_for_fixer(&c, &titles);
    let fix = create_fix_task(core, &g, task, &findings)?;
    g.fix_task_id = Some(fix.id);
    g.fix_seen = false;
    core.store.save_pr_gate(&g)?;
    let blocker = format!("{FIX_WAIT_PREFIX}#{}（{}回目）。修正が終わったら確認し直します", fix.id, g.rounds);
    core.store.update_task(
        task.id,
        TaskPatch {
            status: Some(TaskStatus::Blocked),
            status_line: Some(format!("要修正 → #{} で修正中", fix.id)),
            blocker: Some(blocker.clone()),
            ..Default::default()
        },
    )?;
    core.store.add_event(task.id, "status", &blocker)?;
    if fix.executor == Executor::Desktop
        && let Err(e) = desktop::delegate_in_background(core, fix.id, Brief::Start(None))
    {
        needs_you(core, fix.id, &format!("Claude Desktop に依頼できませんでした: {e:#}"))?;
    }
    core.toast("found", format!("#{} {} を修正します", fix.id, fix.title), Some(fix.id));
    core.emit_tasks();
    Ok(Some(fix))
}

fn needs_you(core: &Core, id: i64, needs: &str) -> Result<()> {
    core.store.update_task(
        id,
        TaskPatch { status: Some(TaskStatus::NeedsYou), needs: Some(needs.into()), blocker: Some(String::new()), ..Default::default() },
    )?;
    core.store.add_event(id, "status", &format!("要対応: {needs}"))?;
    core.toast("needs_you", format!("#{id} {needs}"), Some(id));
    Ok(())
}

fn create_fix_task(core: &Core, g: &PrGate, gate_task: &Task, findings: &str) -> Result<Task> {
    let title = &gate_task.title;
    let label = title.strip_prefix("レビュー ").or_else(|| title.strip_prefix("検品 ")).unwrap_or(title).to_string();
    let t = core.store.create_task(NewTask {
        title: format!("修正 {label}"),
        detail: prompts::pr_fix_detail(&g.pr_url, builder_outcome(core, &g.pr_url)?.as_deref(), findings, g.rounds),
        executor: Some(crate::orchestrator::executor_for(core, Executor::Desktop)?),
        source: Some(SOURCE_FIX.into()),
        // 回ごとに別のチケットにする（source_url は重複判定のキー）
        source_url: Some(format!("{}#belph-fix-{}", g.pr_url, g.rounds)),
        cwd: gate_task.cwd.clone(),
        priority: Some(2),
        // レビューのチケットと同じ段階に並べる
        phase: gate_task.phase,
        plan: gate_task.plan.clone(),
        ..Default::default()
    })?;
    core.store.add_event(t.id, "created", &format!("#{} の確認で要修正", gate_task.id))?;
    Ok(t)
}

#[cfg(test)]
mod tests {
    //! PR レビューは既定の図のとおりに動かして確かめる（GitHub の変化 → レビューさせる・閉じる、レビュー・修正の終わり → 直させる・人に回す）
    use super::*;
    use crate::automaton::testing::{pr_events, see_prs};
    use crate::models::{CheckResult, CheckStatus};
    use crate::state::testing::core_with_sink;
    use std::time::Duration;

    fn pr(sha: &str) -> OpenPr {
        OpenPr {
            url: "https://github.com/o/api/pull/7".into(),
            title: "feat: 宛先の区分".into(),
            number: 7,
            repo: "o/api".into(),
            name: "api".into(),
            head_sha: sha.into(),
        }
    }

    /// 自動実行が ON の Core。desktop は修正を Claude Desktop の会話で進める設定
    fn pr_core(desktop: bool) -> (SharedCore, std::sync::Arc<crate::events::RecordingSink>) {
        let (core, sink) = core_with_sink();
        core.store
            .update_settings(crate::models::SettingsPatch {
                onboarding_done: Some(true),
                autopilot: Some(true),
                desktop_sessions: Some(desktop),
                ..Default::default()
            })
            .unwrap();
        (core, sink)
    }

    fn desktop_core() -> (SharedCore, std::sync::Arc<crate::events::RecordingSink>) {
        pr_core(true)
    }

    fn gate(core: &Core) -> PrGate {
        core.store.get_pr_gate("https://github.com/o/api/pull/7").unwrap().unwrap()
    }

    fn task(core: &Core, id: i64) -> Task {
        core.store.get_task(id).unwrap().unwrap()
    }

    fn expected_review(core: &Core, id: i64) -> crate::models::ExpectedReview {
        let task = task(core, id);
        let info = checks_view(core).unwrap().gates.into_iter().find(|g| g.task_id == id).unwrap();
        crate::models::ExpectedReview {
            head: info.head.unwrap(), check_id: info.check_id.unwrap(), status: task.status, updated_at: task.updated_at,
        }
    }

    /// テストの環境には claude が無いので、修正の Desktop への依頼は裏で失敗して needs_you になる。それを待つ
    async fn wait_delegation_failed(core: &Core, fix_id: i64) {
        for _ in 0..100 {
            if task(core, fix_id).status == TaskStatus::NeedsYou && !core.desktop.is_sending(fix_id) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("#{fix_id} の依頼が終わらない");
    }

    /// 確認役が終わった形にする。「マージ可（head x）」「要修正（head x）\n指摘」ならチェックリストの結果も出す
    fn finish(core: &Core, id: i64, result: &str) {
        let parsed = [(VERDICT_OK, CheckStatus::Ok), (VERDICT_FIX, CheckStatus::Ng)].into_iter().find_map(|(word, status)| {
            let rest = result.strip_prefix(word)?.strip_prefix("（head ")?;
            let (head, body) = rest.split_once('）')?;
            Some((head.to_string(), status, body.trim().to_string()))
        });
        if let Some((head, status, body)) = parsed {
            let item = CheckResult {
                id: "outcome".into(),
                title: "アウトカムを満たす".into(),
                status,
                checked: "rg で呼び出し元を検索".into(),
                evidence: "根拠".into(),
                fix: body,
            };
            core.store.add_pr_check(id, "https://github.com/o/api/pull/7", &head, "api と web を確認", &[item]).unwrap();
        }
        core.store
            .update_task(id, TaskPatch { status: Some(TaskStatus::Done), result: Some(result.into()), session_id: Some("verifier-1".into()), ..Default::default() })
            .unwrap();
    }

    #[tokio::test]
    async fn a_new_pr_and_each_new_head_are_reviewed_in_a_fresh_session() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        let g = gate(&core);
        let t = task(&core, g.task_id);
        assert_eq!((t.status, t.executor, t.source.as_str()), (TaskStatus::Todo, Executor::Background, SOURCE_GATE));
        assert_eq!(t.title, "レビュー api#7 feat: 宛先の区分");
        assert_eq!(t.status_line, "head aaaaaaa の確認待ち");
        assert_eq!(t.phase, Some(DevPhase::Review), "確認役が確かめる段階に並ぶ");
        assert_eq!(g.checked_sha.as_deref(), Some("aaaaaaa1"));

        finish(&core, t.id, "マージ可（head aaaaaaa）: 根拠");
        pr_events(&core).await;
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        assert_eq!(task(&core, t.id).status, TaskStatus::Done, "マージしてよいならそのまま。同じ head は確認し直さない");
        assert_eq!(review(&core, &pr("aaaaaaa1")).unwrap(), None);
        assert_eq!(core.store.list_pr_gates().unwrap().len(), 1);

        // 新しい push は新しい会話で確認する。PR のタイトルの変更もここで揃える
        let renamed = OpenPr { title: "feat: 宛先の区分で配信".into(), ..pr("bbbbbbb2") };
        see_prs(&core, &[renamed]).await;
        let u = task(&core, t.id);
        assert_eq!((u.status, u.session_id, u.result), (TaskStatus::Todo, None, None));
        assert_eq!(u.title, "レビュー api#7 feat: 宛先の区分で配信");
        assert_eq!(gate(&core).checked_sha.as_deref(), Some("bbbbbbb2"));
    }

    #[tokio::test]
    async fn with_the_pr_review_switch_off_nothing_moves() {
        let (core, _) = core_with_sink();
        see_prs(&core, &[pr("a1")]).await;
        assert!(core.store.list_pr_gates().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_manual_verdict_is_for_the_displayed_head_check_and_decision_only() {
        use crate::orchestrator::complete_task;
        let (core, _) = pr_core(false);
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        let id = gate(&core).task_id;
        finish_two(&core, id, "aaaaaaa", CheckStatus::Ok, CheckStatus::Human);
        pr_events(&core).await;
        let expected = expected_review(&core, id);
        let before = task(&core, id);
        assert_eq!(before.status, TaskStatus::NeedsYou);
        assert!(complete_task(&core, id, None).await.is_err());
        for head in ["aaaaaaa", "aaaaaaa2"] {
            let mut other = expected.clone();
            other.head = head.into();
            assert!(complete_task(&core, id, Some(other)).await.is_err(), "head {head} で確定してしまった");
        }
        let mut changed = expected.clone();
        changed.status = TaskStatus::Blocked;
        assert!(complete_task(&core, id, Some(changed)).await.is_err());
        let mut old = expected.clone();
        old.updated_at = "前の版".into();
        assert!(complete_task(&core, id, Some(old)).await.is_err());

        // 同じ head に再提出されても、チケットの版は変わらない。
        let check = core.store.latest_pr_check(id).unwrap().unwrap();
        core.store.add_pr_check(id, &check.pr_url, &check.head, "再確認", &check.items).unwrap();
        assert!(complete_task(&core, id, Some(expected)).await.is_err());
        assert_eq!(task(&core, id), before);
        let current = expected_review(&core, id);
        let done = complete_task(&core, id, Some(current)).await.unwrap();
        assert_eq!(done.result.as_deref(), Some(MANUAL_OK));
    }

    #[tokio::test]
    async fn a_stale_manual_verdict_neither_stops_a_reviewer_nor_expires_an_approval() {
        use crate::models::{Approval, ApprovalStatus};
        use crate::orchestrator::complete_task;
        let (core, _) = pr_core(false);
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        let id = gate(&core).task_id;
        finish_two(&core, id, "aaaaaaa1", CheckStatus::Ok, CheckStatus::Human);
        pr_events(&core).await;
        let before = task(&core, id);
        let expected = expected_review(&core, id);
        let control = crate::runner::RunControl::new();
        let run = core.runs.try_register_task(id, control.clone()).unwrap();
        assert!(complete_task(&core, id, Some(expected.clone())).await.is_err());
        assert!(!control.is_killed());
        core.runs.unregister_task(id, run);

        core.store.insert_approval(&Approval {
            id: "request".into(), requester: "worker".into(), task_id: Some(id), tool_name: "Bash".into(),
            input: json!({}), summary: "操作の承認".into(), status: ApprovalStatus::Pending,
            created_at: crate::store::now_rfc3339(), decided_at: None,
        }).unwrap();
        assert!(complete_task(&core, id, Some(expected)).await.is_err());
        assert_eq!(core.store.get_approval("request").unwrap().unwrap().status, ApprovalStatus::Pending);
        assert_eq!(task(&core, id), before);
    }

    #[tokio::test]
    async fn a_push_observed_during_a_fix_blocks_the_previous_manual_verdict() {
        let (core, _) = pr_core(false);
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        let id = gate(&core).task_id;
        finish(&core, id, "要修正（head aaaaaaa）\n直すこと");
        pr_events(&core).await;
        let expected = expected_review(&core, id);
        let fix = gate(&core).fix_task_id.unwrap();
        core.store.update_task(fix, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        see_prs(&core, &[pr("aaaaaaa2")]).await;
        // 修正役が実行中なので、まだレビューの対象を切り替えていない。
        assert_eq!(gate(&core).checked_sha.as_deref(), Some("aaaaaaa1"));
        let view = checks_view(&core).unwrap();
        assert_eq!(view.gates[0].check_id, None);
        assert!(view.checks.iter().any(|c| c.task_id == id && c.stale));
        assert!(crate::orchestrator::complete_task(&core, id, Some(expected)).await.is_err());
        assert_eq!(task(&core, id).status, TaskStatus::Blocked);
        assert_eq!(task(&core, fix).status, TaskStatus::Running);
    }

    #[tokio::test]
    async fn manual_completion_is_kept_until_a_new_head_even_if_the_checklist_said_fix() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        let id = gate(&core).task_id;
        // 要修正で修正待ち（blocked）になった検品を、人が見て良しとする
        finish(&core, id, "要修正（head aaaaaaa）\n直すこと");
        pr_events(&core).await;
        let fix_id = gate(&core).fix_task_id.unwrap();
        assert_eq!(task(&core, fix_id).phase, Some(DevPhase::Review));
        wait_delegation_failed(&core, fix_id).await;
        assert_eq!(task(&core, id).status, TaskStatus::Blocked);
        let t = crate::orchestrator::complete_task(&core, id, Some(expected_review(&core, id))).await.unwrap();
        assert_eq!((t.status, t.result.as_deref()), (TaskStatus::Done, Some(MANUAL_OK)));

        pr_events(&core).await;
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        let (g, t) = (gate(&core), task(&core, id));
        assert_eq!((t.status, t.result.as_deref()), (TaskStatus::Done, Some(MANUAL_OK)), "同じ head では差し戻さない・人に回さない");
        assert_eq!((g.fix_task_id, g.rounds), (Some(fix_id), 1), "修正を増やさない");

        see_prs(&core, &[pr("bbbbbbb2")]).await;
        assert_eq!(task(&core, id).status, TaskStatus::Todo, "新しい push は確認し直す");
    }

    #[tokio::test]
    async fn dropped_reviews_stay_dropped_and_reviews_of_closed_prs_are_closed() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        core.store.update_task(id, TaskPatch { status: Some(TaskStatus::Dropped), ..Default::default() }).unwrap();
        see_prs(&core, &[pr("b2")]).await;
        assert_eq!(task(&core, id).status, TaskStatus::Dropped);

        core.store.update_task(id, TaskPatch { status: Some(TaskStatus::Blocked), ..Default::default() }).unwrap();
        see_prs(&core, &[]).await;
        let t = task(&core, id);
        assert_eq!((t.status, t.result.as_deref()), (TaskStatus::Done, Some(PR_CLOSED)));
        pr_events(&core).await;
        assert_eq!(task(&core, id).status, TaskStatus::Done, "閉じた PR のチケットを人に回さない");
    }

    #[tokio::test]
    async fn a_mergeable_review_is_marked_closed_when_its_pr_is_merged() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        finish(&core, id, "マージ可（head a1）根拠");
        pr_events(&core).await;
        assert_eq!(task(&core, id).status, TaskStatus::Done);

        see_prs(&core, &[]).await;
        assert_eq!(task(&core, id).result.as_deref(), Some(PR_CLOSED), "マージ可のまま工場に残さない");
    }

    #[tokio::test]
    async fn a_review_held_by_the_human_is_left_alone() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        finish(&core, id, "要修正（head a1）\n- 直す");
        pr_events(&core).await;
        let fix_id = gate(&core).fix_task_id.unwrap();
        wait_delegation_failed(&core, fix_id).await;

        let hold = "利用者の判断で保留中";
        core.store.update_task(id, TaskPatch { status: Some(TaskStatus::Blocked), blocker: Some(hold.into()), ..Default::default() }).unwrap();
        core.store.update_task(fix_id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();

        pr_events(&core).await;
        let t = task(&core, id);
        assert_eq!((t.status, t.blocker.as_deref()), (TaskStatus::Blocked, Some(hold)), "修正が終わっても確認し直さない・人に回し直さない");

        see_prs(&core, &[pr("b2")]).await;
        assert_eq!(task(&core, id).status, TaskStatus::Blocked, "新しい push があっても保留中は確認し直さない");
    }

    #[tokio::test]
    async fn fix_verdict_hands_the_findings_to_desktop_then_rechecks_after_the_fix() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        finish(&core, id, "要修正（head a1）\n- api/handler.go: 旧クライアントの判定が無い");
        pr_events(&core).await;

        let g = gate(&core);
        let fix = task(&core, g.fix_task_id.expect("修正のチケット"));
        wait_delegation_failed(&core, fix.id).await;
        assert_eq!((fix.executor, fix.source.as_str(), fix.title.as_str()), (Executor::Desktop, SOURCE_FIX, "修正 api#7 feat: 宛先の区分"));
        assert!(fix.detail.contains("旧クライアントの判定が無い"));
        assert_eq!(g.rounds, 1);
        assert_eq!(task(&core, id).status, TaskStatus::Blocked);
        pr_events(&core).await;
        assert_eq!(core.store.list_tasks(None, true).unwrap().len(), 2, "同じ結論で修正を重ねて頼まない");

        // 修正中の push では確認し直さない。修正が終わってから
        core.store.update_task(fix.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        see_prs(&core, &[pr("b2")]).await;
        assert_eq!(task(&core, id).status, TaskStatus::Blocked);
        core.store.update_task(fix.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        pr_events(&core).await;
        let t = task(&core, id);
        assert_eq!((t.status, gate(&core).checked_sha.as_deref()), (TaskStatus::Todo, Some("b2")), "GitHub で最後に見た head で確認し直す");
        assert_eq!(gate(&core).fix_task_id, None);

        finish(&core, id, "マージ可（head b2）: 根拠");
        pr_events(&core).await;
        assert_eq!(gate(&core).rounds, 0);
    }

    #[tokio::test]
    async fn without_desktop_sessions_the_fix_runs_in_the_background_even_when_autopilot_is_off() {
        let (core, _) = pr_core(false);
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        finish(&core, id, "要修正（head a1）\n- api/handler.go: 旧クライアントの判定が無い");
        pr_events(&core).await;

        let fix = task(&core, gate(&core).fix_task_id.expect("修正のチケット"));
        assert_eq!((fix.executor, fix.status), (Executor::Background, TaskStatus::Todo));
        assert!(!core.desktop.is_sending(fix.id), "Claude Desktop に依頼しない");
        pr_events(&core).await;
        assert_eq!(task(&core, fix.id).status, TaskStatus::Todo, "Desktop への依頼し直しもしない");
        // 修正のチケットは図の「着手させる」が拾う
        assert!(crate::automaton::is_review_task(&fix));
    }

    /// 要修正 → 修正のチケットを作り、修正役が終わった形（status）にして、修正の終わりを流すまで進める
    async fn fix_and_close(core: &SharedCore, id: i64, head: &str, status: TaskStatus) -> i64 {
        finish(core, id, &format!("要修正（head {head}）\n- PR 説明に確認の節が無い"));
        pr_events(core).await;
        let fix_id = gate(core).fix_task_id.expect("修正のチケット");
        wait_delegation_failed(core, fix_id).await;
        core.store.update_task(fix_id, TaskPatch { status: Some(status), ..Default::default() }).unwrap();
        pr_events(core).await;
        fix_id
    }

    #[tokio::test]
    async fn a_fix_without_push_is_rechecked_on_the_same_head_with_a_fresh_session_and_checklist() {
        // PR 本文の更新・返信だけの修正は push が無く、終わっても人に回されていた
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        let fix_id = fix_and_close(&core, id, "a1", TaskStatus::Done).await;

        let t = task(&core, id);
        assert_eq!(t.status, TaskStatus::Todo, "人に回さず同じ head で確認し直す");
        assert_eq!((t.session_id.as_deref().unwrap_or(""), t.result.as_deref().unwrap_or("")), ("", ""), "前の確認の会話・結論を引き継がない");
        let g = gate(&core);
        assert_eq!((g.checked_sha.as_deref(), g.fix_task_id, g.rounds), (Some("a1"), None, 1), "回数は修正を作った時の分を残す");
        assert_eq!(task(&core, fix_id).status, TaskStatus::Done);

        // 前の確認のチェックリストの結果（同じ head の要修正）は使わない
        finish(&core, id, "確認しました");
        pr_events(&core).await;
        let t = task(&core, id);
        assert_eq!(t.status, TaskStatus::NeedsYou);
        assert!(t.needs.unwrap().starts_with("レビュアーが結果を出さずに"));
        assert_eq!(gate(&core).fix_task_id, None, "前の要修正で修正を重ねて頼まない");
    }

    #[tokio::test]
    async fn fixes_stop_at_the_rounds_the_workflow_allows() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        for round in 1..=3 {
            fix_and_close(&core, id, "a1", TaskStatus::Done).await;
            assert_eq!((task(&core, id).status, gate(&core).rounds), (TaskStatus::Todo, round));
        }
        finish(&core, id, "要修正（head a1）\n- まだ直っていない");
        pr_events(&core).await;
        let t = task(&core, id);
        assert_eq!(t.status, TaskStatus::NeedsYou);
        let needs = t.needs.unwrap();
        assert!(needs.starts_with("3回直しても"), "{needs}");
        assert!(needs.contains("残った ❌: アウトカムを満たす（- まだ直っていない）"), "残った ❌ を書く: {needs}");
        assert_eq!(gate(&core).fix_task_id, None, "上限を超えて修正を頼まない");
    }

    fn queued(core: &Core) -> Vec<(i64, String)> {
        core.store.queued_work().unwrap().into_iter().map(|w| (w.task_id, w.worker)).collect()
    }

    #[tokio::test]
    async fn reviews_and_fixes_made_by_the_workflow_go_straight_to_the_worker_queue() {
        // 図の中で作ったレビュー・修正のチケットは、線で実行役の順番待ちに入る
        let (core, _) = pr_core(false);
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        assert_eq!(queued(&core), vec![(id, "worker".to_string())]);
        assert_eq!(task(&core, id).status, TaskStatus::Todo);
        // 実行役が始めて（順番待ちから出て）、直す項目ありで終わった → 修正のチケットが順番待ちに入る
        core.store.unqueue_work(id).unwrap();
        finish(&core, id, "要修正（head a1）\n- PR 説明に確認の節が無い");
        pr_events(&core).await;
        let fix_id = gate(&core).fix_task_id.expect("修正のチケット");
        assert_eq!(queued(&core), vec![(fix_id, "worker".to_string())]);
        // 修正が終わった → レビューのチケットが順番待ちに戻る
        core.store.unqueue_work(fix_id).unwrap();
        core.store.update_task(fix_id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        pr_events(&core).await;
        assert_eq!(task(&core, id).status, TaskStatus::Todo);
        assert_eq!(queued(&core), vec![(id, "worker".to_string())]);
        // 着手の前に修正の push が見えたら、同じ1件のまま新しい head のレビューになる（古い head で1回余計に回さない）
        see_prs(&core, &[pr("a2")]).await;
        assert_eq!(queued(&core), vec![(id, "worker".to_string())]);
        assert!(task(&core, id).status_line.contains("a2"));
    }

    #[tokio::test]
    async fn a_fix_asked_of_claude_desktop_is_not_queued_for_the_worker() {
        // Claude Desktop の会話に頼んだ修正は、もう頼んであるので実行役の順番待ちに入れない（二重に始めない）
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        core.store.unqueue_work(id).unwrap();
        finish(&core, id, "要修正（head a1）\n- PR 説明に確認の節が無い");
        pr_events(&core).await;
        let fix_id = gate(&core).fix_task_id.expect("修正のチケット");
        wait_delegation_failed(&core, fix_id).await;
        assert_eq!(queued(&core), vec![]);
    }

    #[tokio::test]
    async fn a_dropped_fix_goes_to_the_human() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        let fix_id = fix_and_close(&core, id, "a1", TaskStatus::Dropped).await;
        let t = task(&core, id);
        assert_eq!(t.status, TaskStatus::NeedsYou);
        assert!(t.needs.unwrap().contains(&format!("修正のチケット #{fix_id} が取り下げられました")));
        pr_events(&core).await;
        assert_eq!(task(&core, id).status, TaskStatus::NeedsYou, "同じ修正を2回流さない");
    }

    #[tokio::test]
    async fn a_stale_fix_verdict_after_the_fix_closed_goes_back_to_a_fresh_check() {
        // 修正が done（push 無し）の後、検品が古い会話で前の「要修正」を出し直して done になり、
        // 「検品 done・要修正・修正 done・head 同じ」で誰も動かなくなった
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        finish(&core, id, "要修正（head a1）\n- PR 本文の根拠が違う");
        pr_events(&core).await;
        let fix_id = gate(&core).fix_task_id.unwrap();
        wait_delegation_failed(&core, fix_id).await;
        core.store.update_task(fix_id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        finish(&core, id, "要修正（head a1）\n- PR 本文の根拠が違う");
        pr_events(&core).await;

        let t = task(&core, id);
        assert_eq!(t.status, TaskStatus::Todo, "新しい会話で確認し直す");
        assert_eq!(t.session_id.as_deref().unwrap_or(""), "");
        let g = gate(&core);
        assert_eq!((g.fix_task_id, g.rounds), (None, 1));
    }

    /// ng と ok（human にもできる）の2項目で結果を出して終える
    fn finish_two(core: &Core, id: i64, head: &str, outcome: CheckStatus, system: CheckStatus) {
        let item = |id: &str, status| CheckResult {
            id: id.into(),
            title: format!("項目 {id}"),
            status,
            checked: format!("{id} を検索"),
            evidence: format!("{id} の根拠"),
            fix: if status == CheckStatus::Ok { String::new() } else { format!("{id} ですること") },
        };
        core.store.add_pr_check(id, &pr("x").url, head, "確認", &[item("outcome", outcome), item("system", system)]).unwrap();
        core.store.update_task(id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
    }

    #[tokio::test]
    async fn after_a_fix_without_a_push_only_the_ng_items_are_checked_again() {
        let (core, _) = pr_core(false);
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        let id = gate(&core).task_id;
        assert!(task(&core, id).detail.contains("全部の項目を調べる"));
        finish_two(&core, id, "aaaaaaa1", CheckStatus::Ng, CheckStatus::Ok);
        pr_events(&core).await;
        let fix = |core: &Core| gate(core).fix_task_id.expect("修正のチケット");
        core.store.update_task(fix(&core), TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        pr_events(&core).await;
        let detail = task(&core, id).detail;
        assert!(detail.contains("前回 ng だった項目だけを調べ直す") && detail.contains("system の根拠"), "{detail}");

        // push があれば、前の結果は渡さず全項目を確かめる
        finish_two(&core, id, "aaaaaaa1", CheckStatus::Ng, CheckStatus::Ok);
        pr_events(&core).await;
        see_prs(&core, &[pr("bbbbbbb2")]).await;
        let detail = task(&core, id).detail;
        assert!(detail.contains("全部の項目を調べる") && !detail.contains("system の根拠"), "{detail}");
    }

    #[tokio::test]
    async fn human_checks_left_on_a_closed_pr_become_one_ticket_for_the_human() {
        let left = |core: &Core| core.store.find_task_by_source_url(&format!("{}#belph-human", pr("x").url)).unwrap();
        let (core, _) = pr_core(false);
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        let id = gate(&core).task_id;
        finish_two(&core, id, "aaaaaaa1", CheckStatus::Ok, CheckStatus::Human);
        pr_events(&core).await;
        assert!(left(&core).is_none(), "PR が開いている間は、レビューのチケットが持つ");
        see_prs(&core, &[]).await;
        assert_eq!(task(&core, id).result.as_deref(), Some(PR_CLOSED));
        let t = left(&core).expect("人の確認のチケット");
        assert_eq!((t.status, t.executor, t.title.as_str()), (TaskStatus::NeedsYou, Executor::Human, "人の確認 api#7"));
        assert!(t.detail.contains("system ですること") && !t.detail.contains("項目 outcome"), "{}", t.detail);
        // 完了にした後に閉じる処理がもう一度来ても、作り直さない
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        close_pr(&core, &pr("x").url).unwrap();
        assert_eq!(left(&core).unwrap().id, t.id);

        // 人がレビューを手で完了にしていれば、確かめ終わっている
        let (core, _) = pr_core(false);
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        let id = gate(&core).task_id;
        finish_two(&core, id, "aaaaaaa1", CheckStatus::Ok, CheckStatus::Human);
        pr_events(&core).await;
        crate::orchestrator::complete_task(&core, id, Some(expected_review(&core, id))).await.unwrap();
        see_prs(&core, &[]).await;
        assert!(left(&core).is_none());
    }

    #[tokio::test]
    async fn the_reviewer_reads_the_users_profile() {
        let (core, _) = pr_core(false);
        core.store.update_settings(crate::models::SettingsPatch { work_profile: Some("アウトカムは事業の前進で判断する".into()), ..Default::default() }).unwrap();
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        assert!(task(&core, gate(&core).task_id).detail.contains("アウトカムは事業の前進で判断する"));
    }

    #[tokio::test]
    async fn a_push_during_the_review_is_reviewed_again_instead_of_judging_the_old_head() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        // レビュー中に GitHub が新しい head を見た（レビュー中なのでその時はやり直さない）
        core.store
            .update_automaton(|st| st.baselines.get_mut("github").unwrap().prs.get_mut("https://github.com/o/api/pull/7").unwrap().head_sha = "b2".into())
            .unwrap();
        finish(&core, id, "要修正（head a1）\n- 古い head の指摘");
        pr_events(&core).await;
        let (t, g) = (task(&core, id), gate(&core));
        assert_eq!((t.status, g.checked_sha.as_deref(), g.fix_task_id), (TaskStatus::Todo, Some("b2"), None), "古い head の指摘で直させない");
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn a_check_interrupted_by_a_restart_resumes_in_a_new_conversation_without_the_old_result() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), &format!(r#"printf '%s\n' "$@" > "{}/args.txt""#, dir.path().display()));
        core.store
            .update_settings(crate::models::SettingsPatch { onboarding_done: Some(true), autopilot: Some(true), ..Default::default() })
            .unwrap();
        crate::mcp::serve(core.clone()).await.unwrap();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        // 前の会話が要修正を出したあと、確認し直しの途中でアプリが再起動した
        finish(&core, id, "要修正（head a1）\n- 返信が無い");
        let old = core.store.latest_pr_check(id).unwrap().unwrap();
        core.store
            .update_task(id, TaskPatch { status: Some(TaskStatus::Running), session_id: Some("old-session".into()), ..Default::default() })
            .unwrap();
        crate::orchestrator::recover_on_startup(&core).unwrap();
        let t = task(&core, id);
        assert_eq!(t.status, TaskStatus::Todo, "中断した確認は自動で着手される todo に戻る");
        assert!(crate::automaton::is_review_task(&t), "PR レビューのチケットとして図の着手に拾われる");

        crate::orchestrator::start_task(&core, id, None).await.unwrap();
        let path = dir.path().join("args.txt");
        let mut args = String::new();
        for _ in 0..100 {
            if let Ok(a) = std::fs::read_to_string(&path) {
                args = a;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(args.lines().any(|a| a == "--session-id"), "新しい会話で始める: {args}");
        assert!(!args.contains("old-session"), "前の会話を引き継がない");
        assert_eq!(gate(&core).check_after, old.id);

        // 新しい会話が結果を出さずに前の文を書いて終わっても、前の要修正で修正を頼まない
        for _ in 0..100 {
            if !core.runs.is_task_running(id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        core.store
            .update_task(id, TaskPatch { status: Some(TaskStatus::Done), result: old_result(&core, id), ..Default::default() })
            .unwrap();
        pr_events(&core).await;
        assert_eq!(gate(&core).fix_task_id, None);
        assert!(task(&core, id).needs.unwrap().starts_with("レビュアーが結果を出さずに"));
    }

    fn old_result(core: &Core, id: i64) -> Option<String> {
        let c = core.store.latest_pr_check(id).unwrap().unwrap();
        Some(checklist::result_text(&c.head, &c.summary, &c.items))
    }

    #[tokio::test]
    async fn a_fix_whose_delegation_was_interrupted_is_sent_again() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        finish(&core, id, "要修正（head a1）\n- x");
        pr_events(&core).await;
        let fix_id = gate(&core).fix_task_id.unwrap();
        wait_delegation_failed(&core, fix_id).await;
        // Desktop に届く前にアプリが再起動した形（作られたままの todo）
        core.store.update_task(fix_id, TaskPatch { status: Some(TaskStatus::Todo), needs: Some(String::new()), ..Default::default() }).unwrap();
        pr_events(&core).await;
        wait_delegation_failed(&core, fix_id).await;
        let tries = core.store.list_events(fix_id, 50).unwrap().iter().filter(|e| e.text.starts_with("Claude Desktop に依頼できませんでした")).count();
        assert_eq!(tries, 2, "もう一度依頼した");
        assert_eq!(task(&core, id).status, TaskStatus::Blocked, "修正待ちのまま");
    }

    #[tokio::test]
    async fn only_items_for_the_human_go_to_the_human_with_those_items() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        let item = |id: &str, title: &str, status| CheckResult {
            id: id.into(),
            title: title.into(),
            status,
            checked: "確認した".into(),
            evidence: format!("{title}の根拠"),
            fix: String::new(),
        };
        // 根拠の書き出し（確かめて済んだこと）を120字で切って出し、人がすることが読めなかった
        let ask = format!("app#12 のマージを待つか、dev だけなので先にマージするかを決める。{}", "理由を添える。".repeat(20));
        let release = CheckResult { fix: ask.clone(), ..item("release", "リリース順序と切り戻し", CheckStatus::Human) };
        // human に fix を書かせる前の結果は根拠を出す
        let items = [item("outcome", "アウトカムを満たす", CheckStatus::Ok), release, item("data", "本番データと合う", CheckStatus::Human)];
        core.store.add_pr_check(id, "https://github.com/o/api/pull/7", "a1", "確認", &items).unwrap();
        core.store.update_task(id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        pr_events(&core).await;
        let t = task(&core, id);
        assert_eq!(t.status, TaskStatus::NeedsYou);
        let needs = t.needs.unwrap();
        assert!(needs.contains(&format!("リリース順序と切り戻し: {ask}")), "人がすることを切らずに出す: {needs}");
        assert!(!needs.contains("リリース順序と切り戻しの根拠") && !needs.contains("アウトカム"), "{needs}");
        assert!(needs.contains("本番データと合う: 本番データと合うの根拠"), "{needs}");
        assert_eq!(gate(&core).fix_task_id, None, "直す項目が無いので修正は頼まない");
    }

    #[tokio::test]
    async fn a_push_is_rechecked_even_while_the_fixer_waits_for_a_human() {
        // 修正役が push 後に人の返事待ちになり、検品が「修正中」のまま止まった
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        finish(&core, id, "要修正（head a1）\n- x");
        pr_events(&core).await;
        let fix_id = gate(&core).fix_task_id.unwrap();
        wait_delegation_failed(&core, fix_id).await; // 修正のチケットは needs_you
        see_prs(&core, &[pr("b2")]).await;
        assert_eq!(task(&core, id).status, TaskStatus::Todo);
        let f = task(&core, fix_id);
        assert_eq!((f.status, f.result.as_deref()), (TaskStatus::Done, Some("新しい head b2 を確認し直すので、この修正は閉じた")));
    }

    #[tokio::test]
    async fn a_review_moved_to_desktop_goes_back_to_the_background_checker() {
        // Desktop で開かれた検品のチケットが、自動で着手されないまま止まった
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        core.store.update_task(id, TaskPatch { executor: Some(Executor::Desktop), ..Default::default() }).unwrap();
        pr_events(&core).await;
        assert_eq!(task(&core, id).executor, Executor::Background);
        core.store.update_task(id, TaskPatch { executor: Some(Executor::Desktop), status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        see_prs(&core, &[pr("b2")]).await;
        assert_eq!((task(&core, id).status, task(&core, id).executor), (TaskStatus::Todo, Executor::Background));
    }

    #[tokio::test]
    async fn unreadable_verdict_goes_to_the_human() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        finish(&core, id, "確認しました");
        pr_events(&core).await;
        assert_eq!(task(&core, id).status, TaskStatus::NeedsYou);
    }

    #[tokio::test]
    async fn the_fixer_reads_the_request_the_pr_was_made_for() {
        let (core, _) = desktop_core();
        let p = pr("a1");
        core.store
            .create_task(NewTask {
                title: "送料".into(),
                detail: "学生が送料無料で本を買える".into(),
                source_url: Some(p.url.clone()),
                status: Some(TaskStatus::Done),
                ..Default::default()
            })
            .unwrap();
        see_prs(&core, &[p]).await;
        finish(&core, gate(&core).task_id, "要修正（head a1）");
        pr_events(&core).await;
        let fix = task(&core, gate(&core).fix_task_id.unwrap());
        wait_delegation_failed(&core, fix.id).await;
        assert!(fix.detail.contains("学生が送料無料で本を買える"), "{}", fix.detail);
    }

    #[tokio::test]
    async fn the_verdict_comes_from_the_checklist_not_from_what_the_verifier_wrote() {
        // 確認役の文章の「マージ可」をそのまま信じていた
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        finish(&core, id, "要修正（head a1）\nweb/src/Item.tsx: 権限なしで落ちる");
        core.store.update_task(id, TaskPatch { result: Some("マージ可（head a1）。問題なし".into()), ..Default::default() }).unwrap();
        pr_events(&core).await;
        let g = gate(&core);
        let fix = task(&core, g.fix_task_id.expect("項目に ng があるので直しに回す"));
        wait_delegation_failed(&core, fix.id).await;
        assert!(fix.detail.contains("❌ アウトカムを満たす") && fix.detail.contains("確認役が調べたこと: rg で呼び出し元を検索"), "{}", fix.detail);
        assert!(task(&core, id).result.unwrap().starts_with("要修正（head a1）"), "チケットの結論も項目に合わせる");
    }

    #[tokio::test]
    async fn a_result_for_an_old_head_does_not_count() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        finish(&core, id, "マージ可（head a1）。根拠");
        see_prs(&core, &[pr("b2")]).await;
        finish(&core, id, "マージ可です"); // チェックリストの結果を出さずに終わった
        pr_events(&core).await;
        assert_eq!(task(&core, id).status, TaskStatus::NeedsYou, "前の head の結果ではマージ可にしない");
    }

    #[tokio::test]
    async fn checklist_edits_reach_the_next_check() {
        let (core, _) = desktop_core();
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        assert!(task(&core, id).detail.contains("id: system"));
        let mut rules = core.store.get_settings().unwrap().phase_rules;
        let items = &mut rules.last_mut().unwrap().acceptance;
        items.push(crate::models::ChecklistItem {
            id: "screens".into(),
            title: "画面のスクリーンショット".into(),
            how: "before / after を貼る".into(),
            repos: vec!["web".into()],
            enabled: true,
        });
        items.push(crate::models::ChecklistItem { id: "api_only".into(), title: "API の項目".into(), how: "x".into(), repos: vec!["o/api".into()], enabled: true });
        core.store.update_settings(crate::models::SettingsPatch { phase_rules: Some(rules), ..Default::default() }).unwrap();
        finish(&core, id, "マージ可（head a1）。根拠");
        see_prs(&core, &[pr("b2")]).await;
        let detail = task(&core, id).detail;
        assert!(detail.contains("### API の項目（id: api_only）"), "新しい head の確認から効く");
        assert!(!detail.contains("スクリーンショット"), "ほかのリポジトリの項目は入れない");
    }

    #[tokio::test]
    async fn the_screen_gets_the_reviewers_items_under_the_review_stage_with_the_pr_link() {
        let (core, _) = desktop_core();
        let b = core.store.create_task(NewTask { title: "宛先の区分".into(), phase: Some(DevPhase::Qa), ..Default::default() }).unwrap();
        core.store.update_task(b.id, TaskPatch { result: Some("PR https://github.com/o/api/pull/7 を出した".into()), ..Default::default() }).unwrap();
        let ok = CheckResult { id: "tests".into(), title: "テスト".into(), status: CheckStatus::Ok, checked: "実行した".into(), evidence: "通った".into(), fix: String::new() };
        core.store.save_task_checks(b.id, DevPhase::Implementation, &[ok]).unwrap();
        see_prs(&core, &[pr("aaaaaaa1")]).await;
        let id = gate(&core).task_id;

        // 確認役が結果を出す前: 開発のチケットの結果と、PR の対応だけ
        let v = checks_view(&core).unwrap();
        assert_eq!(v.links, vec![PrLink { task_id: b.id, gate_task_id: id }]);
        assert_eq!(v.checks.iter().map(|c| (c.task_id, c.phase, c.id.as_str(), c.head.as_deref(), c.stale)).collect::<Vec<_>>(), [(b.id, DevPhase::Implementation, "tests", None, false)]);
        assert_eq!(v.gates, vec![GateInfo { task_id: id, pr_url: pr("x").url, head: Some("aaaaaaa1".into()), check_id: None, rounds: 0, fix_task_id: None, summary: None }]);

        finish(&core, id, "要修正（head aaaaaaa）\n- 旧クライアントの判定が無い");
        let v = checks_view(&core).unwrap();
        let mine: Vec<&TaskCheck> = v.checks.iter().filter(|c| c.task_id == id).collect();
        assert_eq!(mine.len(), 1);
        let c = mine[0];
        assert_eq!((c.phase, c.id.as_str(), c.status, c.head.as_deref(), c.stale), (DevPhase::Review, "outcome", CheckStatus::Ng, Some("aaaaaaa"), false));
        assert!(c.fix.contains("旧クライアント") && !c.at.is_empty());
        assert_eq!(v.gates[0].summary.as_deref(), Some("api と web を確認"));
        assert_eq!(v.gates[0].check_id, Some(core.store.latest_pr_check(id).unwrap().unwrap().id));

        // 新しい push で確認し直している間は、前の head の結果を古いものとして出す
        see_prs(&core, &[pr("bbbbbbb2")]).await;
        let v = checks_view(&core).unwrap();
        let c = v.checks.iter().find(|c| c.task_id == id).unwrap();
        assert_eq!((c.head.as_deref(), c.stale), (Some("aaaaaaa"), true));
        assert_eq!(v.gates[0].head.as_deref(), Some("bbbbbbb2"));
        assert_eq!(v.gates[0].check_id, None);
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["checks"][0]["taskId"], b.id);
        assert!(json["checks"][0]["head"].is_null() && json["checks"][0]["stale"] == false, "実行役の結果にも head・stale を必ず出す");
        assert_eq!(json["gates"][0]["prUrl"], pr("x").url);
        assert_eq!(json["links"][0]["gateTaskId"], id);
    }

    #[tokio::test]
    async fn the_review_type_cannot_be_removed_so_a_pr_no_task_claims_is_still_reviewed() {
        let (core, _) = desktop_core();
        let mut rules = core.store.get_settings().unwrap().phase_rules;
        rules.pop();
        assert!(core.store.update_settings(crate::models::SettingsPatch { phase_rules: Some(rules), ..Default::default() }).is_err());
        see_prs(&core, &[pr("a1")]).await;
        let id = gate(&core).task_id;
        assert_eq!(task(&core, id).stages(), std::slice::from_ref(crate::phases::review_type(&core.store.get_settings().unwrap().phase_rules).unwrap()));
    }

    #[test]
    fn parse_pr_url_reads_repo_and_number() {
        assert_eq!(parse_pr_url("https://github.com/o/api/pull/7"), Some(("o/api".into(), "api".into(), 7)));
        assert_eq!(parse_pr_url("https://github.com/o/api/pull/7#belph-fix-1"), Some(("o/api".into(), "api".into(), 7)));
        assert_eq!(parse_pr_url("https://github.com/o/api/issues/7"), None);
    }

    #[test]
    fn gate_uses_the_outcome_of_the_task_that_built_the_pr() {
        let (core, _) = desktop_core();
        let b = core.store.create_task(NewTask { title: "宛先の区分".into(), detail: "完了条件: 区分で配信できる".into(), ..Default::default() }).unwrap();
        core.store.update_task(b.id, TaskPatch { result: Some("PR https://github.com/o/api/pull/7 を出した".into()), ..Default::default() }).unwrap();
        review(&core, &pr("a1")).unwrap();
        assert!(task(&core, gate(&core).task_id).detail.contains("完了条件: 区分で配信できる"));
    }

    #[test]
    fn local_repo_finds_a_clone_next_to_the_default_cwd_or_under_project() {
        let home = tempfile::tempdir().unwrap();
        let api = home.path().join("project/api");
        std::fs::create_dir_all(api.join(".git")).unwrap();
        assert_eq!(local_repo(home.path(), Some("~/project/web"), "api"), Some(api.clone()));
        assert_eq!(local_repo(home.path(), None, "api"), Some(api));
        assert_eq!(local_repo(home.path(), None, "nothing"), None);
    }
}
