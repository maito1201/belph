//! オートメーションの実行の記録。「何が、どのノードを通って、どうなったか」を1回分ずつ残し、画面へ知らせる。
//! 記録は3種類: 図をたどった1回分（automaton.rs の Walk）・AI エージェントの1回分・実行役の1回分（orchestrator.rs）。
//! ファンクションごとに直近 KEEP 件を持つ。1つの記録は、通ったノードが入っているファンクション全部（最上位は空文字）の記録になる。
//!
//! 定期の見回りは、ほとんどの回で何も起きない。同じ道を通って何も起きなかった回は1件にまとめて回数を数える（起きたことが押し出されないように）。
//! 記録は動作の付け足しなので、残せなくてもエンジンは止めずに log へ出す

use crate::events;
use crate::models::{AutomationRun, RunAct, RunSource, RunState, RunStep};
use crate::orchestrator::clip;
use crate::state::Core;
use crate::store::now_rfc3339;
use crate::workflow::Workflow;
use anyhow::Result;
use serde_json::json;

/// ファンクションごとに残す件数
pub const KEEP: i64 = 30;
/// 1つのノードに出す、流れた項目の名前の数（件数は別に持つ）
const ITEMS_MAX: usize = 3;
const TEXT_MAX: usize = 200;
/// AI の動きとして残す数（古い順に捨てる）
const ACTS_MAX: usize = 12;

pub fn item_labels(labels: impl IntoIterator<Item = String>) -> Vec<String> {
    labels.into_iter().take(ITEMS_MAX).map(|s| clip(s.trim(), 80)).collect()
}

/// steps のノードが入っているファンクションを、外側も含めて重ならないように並べる。最上位（空文字）は必ず入る
fn functions_of(wf: &Workflow, steps: &[RunStep]) -> Vec<String> {
    let mut out = vec![String::new()];
    for s in steps {
        let mut at = wf.node(&s.node).map(|n| n.parent.clone()).unwrap_or_default();
        while !at.is_empty() && !out.contains(&at) {
            let up = wf.node(&at).map(|n| n.parent.clone()).unwrap_or_default();
            out.push(at);
            at = up;
        }
    }
    out
}

fn emit(core: &Core, run: &AutomationRun, removed: Option<i64>) {
    core.sink.emit(events::AUTOMATION_RUN, json!({ "run": run, "removed": removed }));
}

fn logged<T>(r: Result<T>) -> Option<T> {
    r.map_err(|e| log::error!("オートメーションの実行の記録: {e:#}")).ok()
}

/// 図をたどっている途中の様子を残す（GitHub を見に行くなど、時間のかかるノードに入る前）。id は残した記録に付く
pub fn progress(core: &Core, run: &mut AutomationRun) {
    logged((|| {
        run.functions = functions_of(&crate::automaton::current_workflow(core)?, &run.steps);
        core.store.save_run(run)?;
        emit(core, run, None);
        Ok(())
    })());
}

/// 図をたどり終えた1回分を残す。同じきっかけの直前の回も何も起きていなければ、その記録にまとめる
pub fn finish(core: &Core, mut run: AutomationRun) {
    logged((|| {
        run.functions = functions_of(&crate::automaton::current_workflow(core)?, &run.steps);
        run.ended_at = Some(now_rfc3339());
        let mut removed = None;
        if run.state == RunState::Quiet
            && let Some(before) = core.store.last_run_of(run.root(), run.id)?
            && before.state == RunState::Quiet
            && before.same_path(&run)
        {
            removed = (run.id != 0).then_some(run.id);
            run = AutomationRun { id: before.id, started_at: before.started_at, repeats: before.repeats + 1, ..run };
        }
        if let Some(id) = removed {
            core.store.delete_run(id)?;
        }
        core.store.save_run(&mut run)?;
        emit(core, &run, removed);
        Ok(())
    })());
}

/// AI（AI エージェント・実行役）が動き始めた。返す id で動きと終わりを足す
pub fn begin_ai(core: &Core, source: RunSource, node: &str, name: &str, task_id: Option<i64>, given: Vec<String>) -> Option<i64> {
    let now = now_rfc3339();
    let count = given.len();
    let step = RunStep { node: node.into(), name: name.into(), count, items: item_labels(given), acted: true, ..Default::default() };
    let mut run = AutomationRun { source, state: RunState::Running, started_at: now.clone(), last_at: now, repeats: 1, task_id, steps: vec![step], ..Default::default() };
    progress(core, &mut run);
    (run.id != 0).then_some(run.id)
}

fn change(core: &Core, id: Option<i64>, f: impl FnOnce(&mut AutomationRun)) {
    let Some(id) = id else { return };
    logged((|| {
        if let Some(run) = core.store.change_run(id, f)? {
            emit(core, &run, None);
        }
        Ok(())
    })());
}

/// AI の今の動きを足す（続けて同じ動きなら足さない）
pub fn act(core: &Core, id: Option<i64>, text: &str) {
    change(core, id, |run| {
        if run.acts.last().is_some_and(|a| a.text == text) {
            return;
        }
        run.acts.push(RunAct { at: now_rfc3339(), text: text.into() });
        let extra = run.acts.len().saturating_sub(ACTS_MAX);
        run.acts.drain(..extra);
    });
}

/// AI が終わった
pub fn end_ai(core: &Core, id: Option<i64>, state: RunState, result: &str) {
    change(core, id, |run| {
        run.state = state;
        run.ended_at = Some(now_rfc3339());
        run.result = clip(result.trim(), TEXT_MAX);
    });
}

/// AI エージェントの道具の呼び出しを、今の動きとして読める文にする。Belph の道具でなければ、実行役と同じ出し方
pub fn agent_activity(name: &str, input: &serde_json::Value) -> Option<String> {
    let Some(tool) = name.strip_prefix("mcp__belph__") else { return crate::orchestrator::worker_activity(name, input) };
    let text = match tool {
        "list_tasks" => "チケットの一覧を見ている",
        "get_task" => "チケットを読んでいる",
        "create_task" => "チケットを作っている",
        "update_task" => "チケットを書き換えている",
        "plan_task" => "踏む段階を決めている",
        "push_task" => "実行役に再開させている",
        "hand_off_task" => "人に回している",
        "get_profile" => "業務の説明を読んでいる",
        _ => return None,
    };
    Some(match input.get("id").and_then(serde_json::Value::as_i64) {
        Some(id) => format!("#{id} {text}"),
        None => text.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::testing::core_with_sink;

    fn step(node: &str, from: Option<&str>) -> RunStep {
        RunStep { node: node.into(), name: node.into(), from: from.map(str::to_string), count: 1, ..Default::default() }
    }

    fn run(state: RunState, steps: Vec<RunStep>) -> AutomationRun {
        let now = now_rfc3339();
        AutomationRun { state, started_at: now.clone(), last_at: now, repeats: 1, steps, ..Default::default() }
    }

    #[test]
    fn a_run_belongs_to_every_function_it_passed_including_the_outer_ones() {
        let (core, sink) = core_with_sink();
        finish(&core, run(RunState::Done, vec![step("fix_done", None), step("recheck", Some("fix_done"))]));
        let all = core.store.list_runs().unwrap();
        assert_eq!(all[0].functions, ["", "fix_result", "pr_loop", "organize"]);
        assert!(sink.names().contains(&events::AUTOMATION_RUN.to_string()));
    }

    #[test]
    fn rounds_where_nothing_happened_are_one_entry_with_a_count() {
        let (core, _) = core_with_sink();
        let quiet = || run(RunState::Quiet, vec![step("every_5min", None), step("blocked", Some("every_5min"))]);
        for _ in 0..3 {
            finish(&core, quiet());
        }
        // 途中まで残した回も、まとめたら消える
        let mut slow = quiet();
        progress(&core, &mut slow);
        assert_eq!(core.store.list_runs().unwrap().len(), 2);
        finish(&core, slow);
        let all = core.store.list_runs().unwrap();
        assert_eq!((all.len(), all[0].repeats), (1, 4));
        // 別の道を通った回・何か起きた回は分ける。起きた後の見回りも、前の見回りにはまとめない
        finish(&core, run(RunState::Done, vec![step("every_5min", None)]));
        finish(&core, quiet());
        assert_eq!(core.store.list_runs().unwrap().iter().map(|r| r.repeats).collect::<Vec<_>>(), [1, 1, 4]);
    }

    #[test]
    fn each_function_keeps_its_own_latest_runs() {
        let (core, _) = core_with_sink();
        finish(&core, run(RunState::Done, vec![step("run_error", None)]));
        for _ in 0..KEEP + 5 {
            finish(&core, run(RunState::Done, vec![step("requested", None)]));
        }
        let all = core.store.list_runs().unwrap();
        let of = |f: &str| all.iter().filter(|r| r.functions.iter().any(|x| x == f)).count() as i64;
        assert_eq!(of("collect"), KEEP);
        assert_eq!(of("retrying"), 1, "よく動くファンクションが、静かなファンクションの記録を押し出さない");
    }

    #[test]
    fn an_ai_run_carries_what_it_is_doing_until_it_ends() {
        let (core, _) = core_with_sink();
        let id = begin_ai(&core, RunSource::Agent, "collector", "収集役", None, vec!["新しい Issue".into()]);
        for i in 0..ACTS_MAX + 3 {
            act(&core, id, &format!("動き {i}"));
        }
        act(&core, id, &format!("動き {}", ACTS_MAX + 2));
        let running = core.store.list_runs().unwrap().remove(0);
        assert_eq!((running.state, running.acts.len()), (RunState::Running, ACTS_MAX));
        assert_eq!(running.acts.last().unwrap().text, format!("動き {}", ACTS_MAX + 2));
        end_ai(&core, id, RunState::Done, "1件作った");
        let ended = core.store.list_runs().unwrap().remove(0);
        assert_eq!((ended.state, ended.result.as_str()), (RunState::Done, "1件作った"));
        assert!(ended.ended_at.is_some());
    }

    #[test]
    fn runs_cut_off_by_quitting_are_not_shown_as_running() {
        let (core, _) = core_with_sink();
        begin_ai(&core, RunSource::Work, "worker", "実行役", Some(1), vec![]);
        crate::orchestrator::recover_on_startup(&core).unwrap();
        let r = core.store.list_runs().unwrap().remove(0);
        assert_eq!(r.state, RunState::Stopped);
        assert!(r.ended_at.is_some());
    }

    #[test]
    fn agent_tools_read_as_what_the_agent_is_doing() {
        assert_eq!(agent_activity("mcp__belph__plan_task", &json!({ "id": 12 })).as_deref(), Some("#12 踏む段階を決めている"));
        assert_eq!(agent_activity("mcp__belph__approve", &json!({})), None);
        assert_eq!(agent_activity("Read", &json!({ "file_path": "/tmp/a.md" })).as_deref(), Some("Read a.md"));
    }
}
