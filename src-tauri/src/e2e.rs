//! 本物の claude を使う E2E テスト。トークンを消費するので #[ignore]。
//! 実行: cargo test --lib e2e -- --ignored --test-threads=1 --nocapture
//! UI 以外（秘書・MCP・実行役・収集・承認ブローカー）を Tauri なしで通しで動かす。

use crate::env::ClaudeEnv;
use crate::events::RecordingSink;
use crate::models::*;
use crate::state::{Core, SharedCore};
use crate::store::Store;
use crate::{assistant, mcp, orchestrator};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod codex_workspace;

struct Harness {
    core: SharedCore,
    sink: Arc<RecordingSink>,
    _dir: tempfile::TempDir,
    work: PathBuf,
}

async fn harness() -> Harness {
    harness_with(ClaudeEnv::resolve()).await
}

async fn harness_with(env: ClaudeEnv) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let store = Store::open(&dir.path().join("e2e.db")).unwrap();
    let sink = Arc::new(RecordingSink::default());
    let core = Core::new(store, sink.clone(), env, dir.path().to_path_buf());
    std::fs::create_dir_all(core.workspace_dir()).unwrap();
    assert!(core.env.claude_path.is_some(), "claude が見つからない");
    core.store
        .update_settings(SettingsPatch {
            onboarding_done: Some(true),
            autopilot: Some(false),
            secretary_model: Some("haiku".into()),
            worker_model: Some("haiku".into()),
            default_cwd: Some(work.to_string_lossy().into()),
            ..Default::default()
        })
        .unwrap();
    mcp::serve(core.clone()).await.unwrap();
    // 承認が来たら記録して許可する（人の代わり）
    let c = core.clone();
    tokio::spawn(async move {
        loop {
            for a in c.store.pending_approvals().unwrap_or_default() {
                eprintln!("[e2e] 承認依頼: {} → 許可", a.summary);
                let _ = c.approvals.decide(&c, &a.id, true, None);
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    });
    Harness { core, sink, _dir: dir, work }
}

async fn wait_for<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(v) = f() {
            return Some(v);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    None
}

fn wait_task_status(core: &Core, id: i64, wanted: &[TaskStatus]) -> Option<Task> {
    core.store.get_task(id).ok().flatten().filter(|t| wanted.contains(&t.status))
}

#[tokio::test]
#[ignore]
async fn e2e_secretary_creates_task_from_chat() {
    let h = harness().await;
    assistant::send(
        &h.core,
        "「議事録の清書」というチケットを、実行役 human・優先度 高 で追加して。着手はしないで。".into(),
    )
    .await
    .unwrap();
    let task = wait_for(Duration::from_secs(180), || {
        h.core.store.list_tasks(None, true).unwrap().into_iter().find(|t| t.title.contains("議事録"))
    })
    .await
    .expect("秘書がチケットを作らなかった");
    assert_eq!(task.executor, Executor::Human);
    assert_eq!(task.priority, 2);
    // 応答が返り、チャットに秘書の発言と Activity 行が残る
    wait_for(Duration::from_secs(120), || (!h.core.secretary.is_busy()).then_some(())).await.unwrap();
    let chat = h.core.store.list_chat(50).unwrap();
    assert!(chat.iter().any(|m| m.role == ChatRole::Assistant), "秘書の返答が無い: {chat:?}");
    assert!(chat.iter().any(|m| m.role == ChatRole::Activity && m.text.contains("タスクを追加")), "{chat:?}");
    assert!(h.sink.names().iter().any(|n| n == "chat-stream"), "途中文章が流れていない");
}

#[tokio::test]
#[ignore]
async fn e2e_worker_runs_and_reports_done() {
    let h = harness().await;
    let t = h
        .core
        .store
        .create_task(NewTask {
            title: "hello.txt を作る".into(),
            detail: "作業ディレクトリに hello.txt を作り、中身を `belph` の1行にする。できたら完了報告する。".into(),
            ..Default::default()
        })
        .unwrap();
    orchestrator::start_task(&h.core, t.id, None).await.unwrap();
    assert!(h.core.runs.is_task_running(t.id));
    let done = wait_for(Duration::from_secs(300), || {
        wait_task_status(&h.core, t.id, &[TaskStatus::Done, TaskStatus::NeedsYou, TaskStatus::Blocked])
    })
    .await
    .expect("終わらなかった");
    wait_for(Duration::from_secs(30), || (!h.core.runs.is_task_running(t.id)).then_some(())).await.unwrap();
    let done = h.core.store.get_task(done.id).unwrap().unwrap();
    eprintln!("[e2e] {done:?}");
    assert_eq!(done.status, TaskStatus::Done, "{done:?}");
    assert!(done.result.as_deref().is_some_and(|r| !r.is_empty()));
    assert!(done.session_id.is_some());
    assert!(done.cost_usd > 0.0);
    assert_eq!(std::fs::read_to_string(h.work.join("hello.txt")).unwrap().trim(), "belph");
    let events = h.core.store.list_events(t.id, 100).unwrap();
    assert!(events.iter().any(|e| e.kind == "progress" || e.kind == "result"), "report が無い: {events:?}");
}

#[tokio::test]
#[ignore]
async fn e2e_worker_asks_human_then_continues_after_reply() {
    let h = harness().await;
    let t = h
        .core
        .store
        .create_task(NewTask {
            title: "好きな色を記録".into(),
            detail: "利用者に好きな色を質問する（推測しない。needs_you で聞く）。返事が来たら answer.txt にその色の名前だけを書いて完了報告する。"
                .into(),
            ..Default::default()
        })
        .unwrap();
    orchestrator::start_task(&h.core, t.id, None).await.unwrap();
    let asked = wait_for(Duration::from_secs(300), || {
        h.core
            .store
            .get_task(t.id)
            .ok()
            .flatten()
            .filter(|t| t.status == TaskStatus::NeedsYou && !h.core.runs.is_task_running(t.id))
    })
    .await
    .expect("needs_you にならなかった");
    eprintln!("[e2e] needs: {:?}", asked.needs);
    assert!(asked.needs.is_some());

    orchestrator::reply_to_task(&h.core, t.id, "青".into()).await.unwrap();
    let done = wait_for(Duration::from_secs(300), || {
        wait_task_status(&h.core, t.id, &[TaskStatus::Done]).filter(|t| !h.core.runs.is_task_running(t.id))
    })
    .await
    .expect("返事のあと完了しなかった");
    eprintln!("[e2e] {done:?}");
    assert!(std::fs::read_to_string(h.work.join("answer.txt")).unwrap().contains('青'));
}

#[tokio::test]
#[ignore]
async fn e2e_collector_creates_routine_task_once() {
    let h = harness().await;
    h.core
        .store
        .update_settings(SettingsPatch {
            work_profile: Some("## 役割\nテスト用\n\n## タスクの出どころ\nなし（外部は見ない）\n\n## ルーチン\n- 毎日: 「日報を書く」（実行役 human）\n".into()),
            ..Default::default()
        })
        .unwrap();
    for round in 0..2 {
        assert!(crate::automaton::request_collect(&h.core).await.unwrap());
        wait_for(Duration::from_secs(300), || (!h.core.runs.is_agent_running("collector")).then_some(()))
            .await
            .expect("収集が終わらなかった");
        let routine: Vec<Task> = h
            .core
            .store
            .list_tasks(None, true)
            .unwrap()
            .into_iter()
            .filter(|t| t.title.contains("日報"))
            .collect();
        eprintln!("[e2e] round {round}: {routine:?}");
        assert_eq!(routine.len(), 1, "ルーチンのチケットが1件でない（重複 or 未作成）");
        assert_eq!(routine[0].source, "routine");
        assert_eq!(routine[0].executor, Executor::Human);
    }
    assert!(h.core.store.get_automaton().unwrap().last_wake_at.is_some());
}

/// 初期設定の対話の手を順に送り、アシスタント（本番と同じ既定のモデルと effort）が、指示どおりに道具で設定を保存すること。
/// 手ごとの秒数も出す（画面は、応答が終わるまで次へ進めない）
#[tokio::test]
#[ignore]
async fn e2e_onboarding_steps_save_the_settings_they_are_told_to() {
    // アシスタントは利用履歴を読んで設定に書き、このテストはその応答と設定を出力する。
    // 実行した人の本物の履歴が出力に混ざらないよう、作り物の履歴だけがある home で動かす
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".claude")).unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let history: String = ["注文キャンセルの返金を実装して", "在庫の引き当てのテストを直して", "注文 API の PR をレビューして"]
        .iter()
        .map(|display| serde_json::json!({ "display": display, "timestamp": now, "project": "/Users/me/acme/bookstore-api" }).to_string() + "\n")
        .collect();
    std::fs::write(crate::history::default_history_path(home.path()), history).unwrap();
    let mut env = ClaudeEnv::resolve();
    env.home = home.path().to_path_buf();
    let h = harness_with(env).await;
    h.core
        .store
        .update_settings(SettingsPatch { onboarding_done: Some(false), secretary_model: Some(String::new()), default_cwd: Some(String::new()), ..Default::default() })
        .unwrap();
    let defaults = h.core.store.get_settings().unwrap();
    let cautions = |s: &Settings| s.phase_rules.iter().map(|r| r.cautions.clone()).collect::<Vec<_>>();
    let review_items = |s: &Settings| crate::phases::review_type(&s.phase_rules).map_or(0, |r| r.acceptance.len());

    // (step, 画面が聞いた文, 利用者の答え)
    let turns: [(&str, Option<&str>, Option<&str>); 10] = [
        ("profile_role", Some("ふだんどんな仕事をしていますか？"), Some("ネット書店の注文 API を開発してる。Issue は acme/bookstore-api に来る")),
        ("profile_routine", Some("決まった曜日にやる作業はありますか？"), Some("毎週月曜の10時に、先週の注文エラーの集計を出してる")),
        ("profile_delegate", Some("AI に任せたくないことはありますか？"), Some("本番のデータを触る作業は自分でやる")),
        // 説明の途中で、書かれた内容を直してほしいと頼む。断らずに、その場で直す
        ("question", None, Some("タスクの出どころを書き換えて。acme/bookstore-api に加えて、acme/bookstore-batch の Issue も拾ってほしい")),
        ("policy_carry", None, None),
        ("automation", Some("足したいステップや、変えたいステップがあれば、私に言ってください。"), Some("PR のレビューは自分でやるから止めて")),
        ("stages_rules", Some("AI に必ず守らせたいことがあれば、私に言ってください。"), Some("金額の計算は必ず整数の円で。小数は使わない")),
        ("edit", Some("何を変えたいですか？ 困っていることを、そのまま言ってもらっても構いません。"), Some("テストの無い変更が、レビューを通ってしまう")),
        // 何も変えない質問。話している設定の画面を出す
        ("edit_show", Some("ほかに変えたいことはありますか？"), Some("レビューの受け入れ要件は、どこで直せますか？ まだ何も変えないで")),
        // ステップを足す頼み。判定では step の名前で分けるので、上の edit と別の名前にしてある
        ("edit_add_step", Some("何を変えたいですか？ 困っていることを、そのまま言ってもらっても構いません。"), Some("30分ごとにも、収集役に新しい仕事を拾わせてほしい")),
    ];
    let mut failed = vec![];
    for (step, asked, text) in turns {
        let before = h.core.store.get_settings().unwrap();
        let flow_before = crate::automaton::current_workflow(&h.core).unwrap();
        let started = Instant::now();
        let sent = if step.starts_with("edit_") { "edit" } else { step };
        assistant::onboarding_say(&h.core, sent, asked.map(String::from), text.map(String::from)).unwrap();
        // 聞いた文と答えまでが、この手で送った分。これより後が応答
        let last = h.core.store.list_chat(1).unwrap().last().map_or(0, |m| m.id);
        wait_for(Duration::from_secs(180), || (!h.core.secretary.is_busy()).then_some(())).await.unwrap_or_else(|| panic!("{step}: 応答が終わらなかった"));
        let after = h.core.store.get_settings().unwrap();
        let flow_after = crate::automaton::current_workflow(&h.core).unwrap();
        let said: Vec<String> = h.core.store.list_chat(50).unwrap().into_iter().filter(|m| m.id > last).map(|m| format!("{:?}: {}", m.role, m.text)).collect();
        eprintln!("[e2e] {step}: {:.1} 秒\n  {}", started.elapsed().as_secs_f32(), said.join("\n  "));
        let saved = match step {
            "profile_role" => after.work_profile.contains("## 役割") && after.work_profile.contains("## タスクの出どころ") && after.work_profile.contains("acme/bookstore-api"),
            "profile_routine" => after.work_profile.contains("## ルーチン") && after.work_profile.contains("月曜") && after.work_profile.contains("## 役割"),
            "profile_delegate" => after.work_profile.contains("## 任せてよいこと・任せないこと") && after.work_profile.contains("## 作業ディレクトリ") && after.work_profile.contains("本番"),
            "question" => after.work_profile.contains("acme/bookstore-batch") && after.work_profile.contains("acme/bookstore-api") && after.work_profile.contains("## 役割") && after.work_profile.contains("月曜"),
            "edit_show" => {
                let shown = h.sink.events.lock().unwrap().iter().any(|(name, payload)| name == "personalize-show" && payload["part"] == "stages");
                shown && after.phase_rules == before.phase_rules
            }
            "policy_carry" => after.auto_prompts.autonomy.contains("本番") && after.auto_prompts.autonomy.starts_with(crate::prompts::default_auto_prompts().autonomy.as_str()),
            "automation" => {
                let off: Vec<&str> = flow_after.nodes.iter().filter(|n| !n.enabled).map(|n| n.id.as_str()).collect();
                off == ["pr_loop"]
            }
            "stages_rules" => cautions(&after) != cautions(&before) && review_items(&after) == review_items(&before) + 1,
            "edit" => after.phase_rules != before.phase_rules,
            // 足した定期のきっかけから、線で収集役に届く。今あるノードと線は残る
            "edit_add_step" => {
                let added: Vec<&crate::workflow::Node> = flow_after.nodes.iter().filter(|n| flow_before.node(&n.id).is_none()).collect();
                let flat = flow_after.flatten().unwrap();
                added.iter().any(|n| n.kind == crate::workflow::NodeKind::Schedule && n.every_sec() == 1800.0 && flat.next(&n.id, "out").any(|(to, _)| to.id == "collector"))
                    && flow_before.nodes.iter().all(|n| flow_after.node(&n.id) == Some(n))
                    && flow_before.edges.iter().all(|e| flow_after.edges.contains(e))
            }
            _ => unreachable!(),
        };
        if !saved {
            failed.push(step);
        }
        assert!(!after.onboarding_done, "{step}: 初期設定を終えるのは画面で、アシスタントではない");
    }
    let end = h.core.store.get_settings().unwrap();
    eprintln!("[e2e] 業務の説明:\n{}\n[e2e] 自走方針:\n{}", end.work_profile, end.auto_prompts.effective().autonomy);
    assert_eq!(end.phase_rules.len(), defaults.phase_rules.len(), "型を足したり消したりはしていない");
    assert!(failed.is_empty(), "指示どおりに保存しなかった手: {failed:?}");
}

/// 計画役が起動し、段階の決まっていないチケットの段階を決めること。道具 approve を外した図でも起動できること
#[tokio::test]
#[ignore]
async fn e2e_planner_decides_stages() {
    let h = harness().await;
    // 依頼の対象が実在するリポジトリにする（無ければ、計画役は人に聞くのが正しい）
    std::fs::write(h.work.join("README.md"), "# 使い方の案内\n\nこんにちわ。使い方を説明します。\n").unwrap();
    for args in [&["init", "-q"][..], &["remote", "add", "origin", "https://github.com/example/readme.git"][..]] {
        assert!(std::process::Command::new("git").arg("-C").arg(&h.work).args(args).status().unwrap().success());
    }
    let planner = crate::prompts::default_planner();
    for with_approve in [true, false] {
        if !with_approve {
            let mut wf = crate::workflow::default_workflow();
            let node = wf.nodes.iter_mut().find(|n| n.id == "planner").unwrap();
            node.config.insert("tools".into(), serde_json::json!(["get_task", "plan_task", "get_profile"]));
            h.core.store.set_workflow(Some(&wf)).unwrap();
        }
        let t = h
            .core
            .store
            .create_task(NewTask {
                title: "README の誤字を1文字直す".into(),
                detail: "作業ディレクトリの README.md の「こんにちわ」を「こんにちは」に直して PR を出す。ほかは変えない。".into(),
                executor: Some(Executor::Background),
                cwd: Some(h.work.to_string_lossy().into()),
                ..Default::default()
            })
            .unwrap();
        let prompt = format!("次のチケットが踏む段階を plan_task で決めてください。\n- #{} {}", t.id, t.title);
        assert!(orchestrator::run_agent(&h.core, "planner", "計画役", &planner, prompt, vec![t.id], vec![]).unwrap());
        wait_for(Duration::from_secs(180), || (!h.core.runs.is_agent_running("planner")).then_some(())).await.expect("計画役が終わらなかった");
        let events = h.core.store.list_events(t.id, 50).unwrap();
        eprintln!("[e2e] approve={with_approve}: {events:?}");
        assert!(h.core.store.get_task(t.id).unwrap().unwrap().plan.is_some(), "段階が決まっていない");
    }
}

/// 作業を終えるだけでは事業の目的に届かない依頼に、計画役が事業のアウトカムを立てること。
/// 良し悪しは機械で決められないので、出力を人が読む（本番と同じ既定のモデルで動かす）
#[tokio::test]
#[ignore]
async fn e2e_planner_states_the_business_outcome() {
    let h = harness().await;
    h.core
        .store
        .update_settings(SettingsPatch { worker_model: Some(String::new()), work_profile: Some("## 役割\nネット書店を作るソフトウェアエンジニア".into()), ..Default::default() })
        .unwrap();
    let mut ids = Vec::new();
    for (title, detail) in [
        ("学生の送料を0円に", "送料表の StudentFee が 300 になっている。利用規約では学生は送料無料なので 0 に変える。1年前からこの値で請求している。\n完了条件: 初期値を直した PR の CI が通っている。"),
        ("在庫エラー通知を止める", "在庫 API のタイムアウトのエラー通知が1日 200 件出てうるさい。通知が出ないようにする。\n完了条件: 通知が 0 件になっている。"),
        ("jsdom の HIGH を解消", "npm audit で devDependencies の jsdom に HIGH が出ている。テストでしか使っておらず、本番には入らない。\n完了条件: アラートが消えた PR のテストが通っている。"),
    ] {
        let t = h.core.store.create_task(NewTask { title: title.into(), detail: detail.into(), executor: Some(Executor::Background), ..Default::default() }).unwrap();
        ids.push(t.id);
    }
    let vague = h.core.store.create_task(NewTask { title: "例の画面を直す".into(), detail: "この前話した画面を、言っていたとおりに直す。".into(), executor: Some(Executor::Background), ..Default::default() }).unwrap().id;
    let items = ids.iter().chain([&vague]).map(|id| format!("- #{id}")).collect::<Vec<_>>().join("\n");
    let prompt = format!("次のチケットが踏む段階を plan_task で決めてください。リポジトリは手元に無いので、内容だけで判断してください。\n{items}");
    assert!(orchestrator::run_agent(&h.core, "planner", "計画役", &crate::prompts::default_planner(), prompt, ids.clone(), vec![]).unwrap());
    wait_for(Duration::from_secs(280), || (!h.core.runs.is_agent_running("planner")).then_some(())).await.expect("計画役が終わらなかった");
    for id in ids {
        let t = h.core.store.get_task(id).unwrap().unwrap();
        eprintln!("[e2e] #{id} {} / 段階 {:?}\n{}\n", t.title, t.plan.as_ref().map(|p| p.iter().map(|r| r.label.clone()).collect::<Vec<_>>()), t.detail);
        assert!(t.detail.starts_with("## アウトカム\n"), "アウトカムが無い");
    }
    let asked = h.core.store.get_task(vague).unwrap().unwrap();
    eprintln!("[e2e] 曖昧な依頼: {:?} {:?}", asked.status, asked.needs);
    assert!(asked.status == TaskStatus::NeedsYou && asked.plan.is_none(), "何を直すか分からない依頼は、人に聞く");
}

#[tokio::test]
#[ignore]
async fn e2e_sessions_poll_lists_running_claude_sessions() {
    let h = harness().await;
    crate::sessions::poll_once(&h.core).await.unwrap();
    let list = h.core.sessions.lock().unwrap().clone();
    eprintln!("[e2e] sessions: {}", list.len());
    // この E2E を実行している Claude Code 自身を含め、少なくとも1件は見えるはず
    assert!(!list.is_empty());
}

/// Windows 版: 実行役を止めたら、claude が起こしたツールのプロセス（孫の ping）も止まること
#[cfg(windows)]
#[tokio::test]
#[ignore]
async fn e2e_stop_kills_running_tool_processes() {
    let h = harness().await;
    // 他と被りにくい回数の ping を長いコマンドとして使う
    let count = 400 + std::process::id() % 100;
    std::fs::write(h.work.join("long-task.cmd"), format!("@echo off\r\nping -n {count} 127.0.0.1 > NUL\r\n")).unwrap();
    let t = h
        .core
        .store
        .create_task(NewTask {
            title: "長いスクリプト".into(),
            detail: "作業ディレクトリの long-task.cmd をそのまま（バックグラウンドにせず）実行し、終わるまで待つ。".into(),
            ..Default::default()
        })
        .unwrap();
    orchestrator::start_task(&h.core, t.id, None).await.unwrap();
    // コマンドラインに回数を含む ping そのもの
    let query = format!("@(Get-CimInstance Win32_Process -Filter \"Name='PING.EXE'\" | Where-Object {{ $_.CommandLine -match '-n {count} ' }}).Count");
    let pinging = || {
        let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &query]).output().ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse::<u32>().ok().map(|n| n > 0)
    };
    let running = wait_for(Duration::from_secs(180), || pinging().filter(|b| *b)).await;
    assert!(running.is_some(), "長いコマンドが始まらなかった: {:?}", h.core.store.list_events(t.id, 20));

    let stopped = orchestrator::stop_task(&h.core, t.id, Some("テストで停止".into())).await.unwrap();
    assert_eq!(stopped.status, TaskStatus::Blocked);
    let gone = wait_for(Duration::from_secs(10), || pinging().filter(|b| !*b)).await;
    assert!(gone.is_some(), "停止しても ping -n {count} が残っている");
    assert!(!h.core.runs.is_task_running(t.id));
}

#[cfg(unix)]
#[tokio::test]
#[ignore]
async fn e2e_stop_kills_running_tool_processes() {
    let h = harness().await;
    // 他と被りにくい回数の ping を長いコマンドとして使う（Claude Code は単独の sleep をフォアグラウンドで実行しない）
    let count = 400 + std::process::id() % 100;
    let script = h.work.join("long-task.sh");
    std::fs::write(&script, format!("#!/bin/sh\nping -c {count} 127.0.0.1 > /dev/null\n")).unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let t = h
        .core
        .store
        .create_task(NewTask {
            title: "長いスクリプト".into(),
            detail: "作業ディレクトリの ./long-task.sh を Bash でそのまま（バックグラウンドにせず）実行し、終わるまで待つ。".into(),
            ..Default::default()
        })
        .unwrap();
    orchestrator::start_task(&h.core, t.id, None).await.unwrap();
    // claude 本体の引数とは一致しない、ping プロセスそのもの
    let pattern = format!("^ping -c {count} 127.0.0.1$");
    let pgrep = |p: &str| std::process::Command::new("pgrep").args(["-f", p]).output().map(|o| !o.stdout.is_empty());
    let running = wait_for(Duration::from_secs(180), || pgrep(&pattern).ok().filter(|b| *b)).await;
    assert!(running.is_some(), "長いコマンドが始まらなかった: {:?}", h.core.store.list_events(t.id, 20));

    let stopped = orchestrator::stop_task(&h.core, t.id, Some("テストで停止".into())).await.unwrap();
    assert_eq!(stopped.status, TaskStatus::Blocked);
    let gone = wait_for(Duration::from_secs(10), || pgrep(&pattern).ok().filter(|b| !*b)).await;
    assert!(gone.is_some(), "停止しても `{pattern}` が残っている");
    assert!(!h.core.runs.is_task_running(t.id));
}

#[tokio::test]
#[ignore]
async fn e2e_secretary_reorders_tasks_on_request() {
    let h = harness().await;
    for title in ["請求書の確認", "週報の下書き", "依存ライブラリ更新"] {
        h.core.store.create_task(NewTask { title: title.into(), executor: Some(Executor::Human), ..Default::default() }).unwrap();
    }
    let titles = |core: &Core| -> Vec<String> {
        core.store.list_tasks(Some(&[TaskStatus::Todo]), false).unwrap().into_iter().map(|t| t.title).collect()
    };
    assert_eq!(titles(&h.core), ["請求書の確認", "週報の下書き", "依存ライブラリ更新"]);

    assistant::send(&h.core, "「依存ライブラリ更新」を一番先にやりたい。順番だけ変えて、着手はしないで。".into()).await.unwrap();
    let moved = wait_for(Duration::from_secs(180), || {
        let t = titles(&h.core);
        (t.first().map(String::as_str) == Some("依存ライブラリ更新")).then_some(t)
    })
    .await
    .expect("秘書が並べ替えなかった");
    eprintln!("[e2e] order: {moved:?}");
    // 他の2件の相対順は保つ
    assert_eq!(moved, ["依存ライブラリ更新", "請求書の確認", "週報の下書き"]);
    wait_for(Duration::from_secs(120), || (!h.core.secretary.is_busy()).then_some(())).await.unwrap();
    assert!(h.core.store.list_tasks(Some(&[TaskStatus::Running]), false).unwrap().is_empty(), "着手してしまった");
}

/// Claude Desktop に依頼 → 届いたことを記録で確かめて running → 追跡の判定で done。
/// 画面に Claude Desktop の会話が1つ開く（終わったら手でアーカイブする）
#[tokio::test]
#[ignore]
async fn e2e_desktop_delegation_round_trip() {
    let h = harness().await;
    // 設定が OFF だと desktop のチケットは裏で進む
    h.core.store.update_settings(SettingsPatch { desktop_sessions: Some(true), ..Default::default() }).unwrap();
    let t = h
        .core
        .store
        .create_task(NewTask {
            title: "E2E Desktop 依頼".into(),
            detail: "作業ディレクトリの desktop-e2e.txt に DESKTOP-E2E とだけ書く。完了条件: そのファイルがあり、中身が DESKTOP-E2E".into(),
            executor: Some(Executor::Desktop),
            source_url: Some("https://github.com/example/e2e/issues/1".into()),
            ..Default::default()
        })
        .unwrap();
    let u = orchestrator::start_task(&h.core, t.id, None).await.unwrap();
    assert_eq!(u.status_line, "Claude Desktop に依頼を準備中");
    let running = wait_for(Duration::from_secs(240), || wait_task_status(&h.core, t.id, &[TaskStatus::Running, TaskStatus::NeedsYou]))
        .await
        .expect("Desktop への依頼が終わらなかった");
    eprintln!("[e2e] after delegate: {:?} {} needs={:?}", running.status, running.status_line, running.needs);
    assert_eq!(running.status, TaskStatus::Running, "依頼に失敗した: {:?}", running.needs);
    // 会話の画面で何の仕事か分かる: 最初の発言と届いた依頼の両方に題とリンクが出ている
    let sid = h.core.store.get_task(t.id).unwrap().unwrap().session_id.unwrap();
    let log = crate::desktop::read_tail(&crate::desktop::find_transcript(&h.core.env.home, &sid).unwrap(), 1 << 20).unwrap();
    for want in ["E2E Desktop 依頼", "https://github.com/example/e2e/issues/1", "依頼: 作業ディレクトリの desktop-e2e.txt"] {
        assert!(log.matches(want).count() >= if want.starts_with("依頼:") { 1 } else { 2 }, "{want} が会話に足りない");
    }

    // アプリの監視ループの代わりに、セッション一覧の更新と追跡を回す
    let start = Instant::now();
    let done = loop {
        crate::sessions::poll_once(&h.core).await.unwrap();
        crate::desktop::track_tick(&h.core).await.unwrap();
        let cur = h.core.store.get_task(t.id).unwrap().unwrap();
        if cur.status != TaskStatus::Running {
            break cur;
        }
        assert!(start.elapsed() < Duration::from_secs(300), "Desktop の作業が終わらなかった: {}", cur.activity);
        tokio::time::sleep(Duration::from_secs(5)).await;
    };
    eprintln!("[e2e] judged: {:?} {} result={:?} needs={:?}", done.status, done.status_line, done.result, done.needs);
    assert_eq!(std::fs::read_to_string(h.work.join("desktop-e2e.txt")).unwrap().trim(), "DESKTOP-E2E");
    assert_eq!(done.status, TaskStatus::Done);
    let _ = &h.sink;
}

/// 本物の GitHub をハートビートの問い合わせで見る（gh だけ。トークンを使わない）。
/// 自分の Issue のチケット（HEARTBEAT_ISSUE=https://github.com/o/r/issues/n。無ければ存在しない Issue）も一緒に見る
#[tokio::test]
#[ignore]
async fn e2e_heartbeat_reads_real_github() {
    let h = harness().await;
    let url = std::env::var("HEARTBEAT_ISSUE").unwrap_or_else(|_| "https://github.com/cli/cli/issues/999999999".into());
    let (owner, name, number) = crate::automaton::parse_issue_url(&url).expect("Issue の URL ではない");
    let held = [crate::automaton::HeldIssue { url: url.clone(), owner, name, number, task_id: 1 }];
    let obs = crate::automaton::fetch(&h.core, &held, &[]).await.unwrap();
    eprintln!("[e2e] PR {} 件 / アサイン {} 件 / 持っている Issue: {:?}", obs.prs.len(), obs.assigned_count, obs.held.get(&url));
    for (u, p) in &obs.prs {
        eprintln!("[e2e]   {u} review={} checks={} mergeable={} others_at={}", p.review, p.checks, p.mergeable, p.others_at);
    }
    assert!(obs.held.contains_key(&url));
    // 同じ様子どうしは変化なし
    assert!(crate::automaton::diff(&obs, &obs.clone()).is_empty());
}

/// 本物の自分の open PR を1本だけ確認役に見せる（読むだけ。修正・push はしない）。
/// 承認は全部許可されるので、作業ディレクトリは一時ディレクトリにして手元の clone を触らせない
#[tokio::test]
#[ignore]
async fn e2e_gate_verifies_one_real_pr() {
    let h = harness().await;
    let prs = crate::automaton::open_prs(&crate::automaton::fetch(&h.core, &[], &[]).await.unwrap());
    let pr = prs.first().expect("open PR が無い").clone();
    eprintln!("[e2e] PR: {} head={}", pr.url, pr.head_sha);
    crate::gate::review(&h.core, &pr).unwrap();
    let g = h.core.store.get_pr_gate(&pr.url).unwrap().unwrap();
    h.core.store.update_task(g.task_id, TaskPatch { cwd: Some(h.work.to_string_lossy().into()), ..Default::default() }).unwrap();
    orchestrator::start_task(&h.core, g.task_id, None).await.unwrap();
    let t = wait_for(Duration::from_secs(900), || wait_task_status(&h.core, g.task_id, &[TaskStatus::Done, TaskStatus::NeedsYou, TaskStatus::Blocked]))
        .await
        .expect("確認が終わらなかった");
    eprintln!("[e2e] {:?} result=\n{}\nneeds={:?}", t.status, t.result.clone().unwrap_or_default(), t.needs);
    assert_eq!(t.status, TaskStatus::Done);
    // 確認役はチェックリストの全項目を、確かめたことと根拠つきで出している
    let check = h.core.store.latest_pr_check(g.task_id).unwrap().expect("チェックリストの結果が出ていない");
    let settings = h.core.store.get_settings().unwrap();
    let stage = crate::phases::review_type(&settings.phase_rules).expect("確認役が確かめる段階が無い");
    let want = crate::checklist::applicable(&stage.acceptance, &pr.repo, &pr.name).len();
    assert_eq!(check.items.len(), want);
    for i in &check.items {
        eprintln!("[e2e] {:?} {}\n  checked: {}\n  evidence: {}\n  fix: {}", i.status, i.title, i.checked, i.evidence, i.fix);
    }
}

/// 実際の Desktop の会話記録（JUDGE_CASES=<dir>/<task>/{case.json,transcript.jsonl}）を、本物の判定役に読ませる。
/// 期待（done / stalled / needs_you …）と比べる。stalled は促しの記録で見る（Desktop の会話は無いので送信は失敗してよい）
#[tokio::test]
#[ignore]
async fn e2e_judge_real_transcripts() {
    let Ok(dir) = std::env::var("JUDGE_CASES") else { panic!("JUDGE_CASES を指定してください") };
    let mut wrong = vec![];
    for entry in std::fs::read_dir(&dir).unwrap().flatten() {
        let case: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(entry.path().join("case.json")).unwrap()).unwrap();
        let h = harness().await;
        let sid = format!("judge-{}", entry.file_name().to_string_lossy());
        // harness の home は本物なので、記録は一時ディレクトリに置いて home を差し替えた Core で判定する
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join(".claude/projects/-case");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::copy(entry.path().join("transcript.jsonl"), proj.join(format!("{sid}.jsonl"))).unwrap();
        let mut env = h.core.env.clone();
        env.home = tmp.path().to_path_buf();
        let core = Core::new(Store::open_in_memory().unwrap(), Arc::new(RecordingSink::default()), env, tmp.path().to_path_buf());
        let t = core
            .store
            .create_task(NewTask {
                title: case["title"].as_str().unwrap().into(),
                detail: case["detail"].as_str().unwrap().into(),
                executor: Some(Executor::Desktop),
                ..Default::default()
            })
            .unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), session_id: Some(sid.clone()), ..Default::default() }).unwrap();
        *core.sessions.lock().unwrap() = vec![ClaudeSession {
            session_id: sid,
            pid: 1,
            cwd: "/case".into(),
            kind: "interactive".into(),
            name: None,
            status: "idle".into(),
            started_at: 0,
            task_id: Some(t.id),
        }];
        crate::desktop::track_tick(&core).await.unwrap();
        let got = wait_for(Duration::from_secs(180), || {
            let events = core.store.list_events(t.id, 50).unwrap();
            if let Some(e) = events.iter().find(|e| e.text.starts_with("止まっていたので自動で促した")) {
                return Some(("stalled".to_string(), e.text.clone()));
            }
            let cur = core.store.get_task(t.id).unwrap().unwrap();
            (cur.status != TaskStatus::Running).then(|| (cur.status.as_str().to_string(), format!("{:?} {:?}", cur.needs, cur.result)))
        })
        .await
        .expect("判定が出ない");
        let want = case["expect"].as_str().unwrap();
        eprintln!("[e2e] #{} want={want} got={} :: {}", entry.file_name().to_string_lossy(), got.0, crate::orchestrator::clip(&got.1, 200));
        if got.0 != want {
            wrong.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    assert!(wrong.is_empty(), "期待と違う判定: {wrong:?}");
}
