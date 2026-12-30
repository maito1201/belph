//! claude の stream-json 出力の解釈。担当: Agent B（claude engine）
//! 検証済みの claude 2.1.296 の出力（1行1JSON）:
//!  {"type":"system","subtype":"init","session_id","model","permissionMode","tools":[...],"mcp_servers":[{name,status}]}
//!  {"type":"system","subtype":"hook_started"|"hook_response"|"status"|"commands_changed", ...} → 無視
//!  {"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"…"}}} (--include-partial-messages 時)
//!  {"type":"assistant","message":{"content":[{"type":"text","text"}|{"type":"thinking"}|{"type":"tool_use","id","name","input"}]}}
//!  {"type":"user","message":{"content":[{"type":"tool_result","tool_use_id","content":str|[{type:text,text}],"is_error"}]}}
//!  {"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"five_hour":{"utilization":0.0,"resetsAt":…}}}}
//!  {"type":"system","subtype":"post_turn_summary","status_category":"completed"|…,"status_detail":"1+1の答え: 2","needs_action":""}
//!  {"type":"result","subtype":"success"|…,"is_error":false,"result":"…","session_id","total_cost_usd":0.0094,"num_turns":1,"permission_denials":[]}
//! stream-json 入力1件: {"type":"user","message":{"role":"user","content":"…"}}（1ターンごとに result が1つ返る）
//! 失敗時の result は "result" が無く "errors":["No conversation found with session ID: …"] を持つことがある。

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOutcome {
    Ended,
    Failed,
    Cancelled,
}

impl ToolOutcome {
    pub fn kind(self) -> &'static str {
        match self {
            Self::Ended => "tool_end",
            Self::Failed => "tool_failed",
            Self::Cancelled => "tool_cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    Init { session_id: String, model: String },
    /// 新しい assistant メッセージの開始（途中文章のリセットに使う）
    MessageStart,
    WorkerPlan(Vec<crate::models::WorkerStep>),
    FilesChanged,
    CommandEnd { overlapped_edit: bool, command: String, cwd: String, exit_code: Option<i64>, failed: bool },
    TextDelta { text: String },
    /// assistant メッセージの text ブロック1つ
    AssistantText { text: String },
    ToolUse { id: String, name: String, input: Value },
    /// RPC の終了通知。成功・検証の判定には使わない。
    ToolFinished { id: String, outcome: ToolOutcome },
    ToolResult { tool_use_id: String, is_error: bool, text: String },
    /// ターン終わりの要約（category: "completed" など。needs_action が空でなければ人の対応が要る）
    TurnSummary { category: String, detail: String, needs_action: String },
    /// 5時間枠の使用率
    RateLimit { utilization: Option<f64>, resets_at: Option<i64> },
    Result { ok: bool, text: String, cost_usd: f64, session_id: Option<String>, permission_denials: usize },
}

/// 一部分だけ数えると進捗を誤認させるため、不正・過大な一覧は表示を解除する。
pub fn worker_steps(entries: &Value, key: &str) -> Vec<crate::models::WorkerStep> {
    use crate::models::{StepStatus, WorkerStep};
    let Some(rows) = entries.as_array().filter(|a| a.len() <= 100) else { return vec![] };
    rows.iter().map(|row| {
        let status = match row["status"].as_str()? {
            "pending" => StepStatus::Pending,
            "in_progress" | "inProgress" => StepStatus::InProgress,
            "completed" => StepStatus::Completed,
            "cancelled" | "canceled" => StepStatus::Cancelled,
            _ => return None,
        };
        let value = row[key].as_str()?.trim();
        if value.is_empty() || value.chars().count() > 500 { return None; }
        Some(WorkerStep { text: value.split_whitespace().collect::<Vec<_>>().join(" "), status })
    }).collect::<Option<Vec<_>>>().unwrap_or_default()
}

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

/// サブエージェント内のメッセージか（チャットの文章に混ぜない）
fn from_subagent(v: &Value) -> bool {
    v.get("parent_tool_use_id").is_some_and(|p| !p.is_null())
}

/// 1行を解釈する。解釈できない・関係ない行は空
pub fn parse_line(line: &str) -> Vec<StreamEvent> {
    let line = line.trim();
    if line.is_empty() {
        return vec![];
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    match v.get("type").and_then(Value::as_str) {
        Some("system") => parse_system(&v).into_iter().collect(),
        Some("stream_event") if !from_subagent(&v) => parse_stream_event(&v).into_iter().collect(),
        Some("assistant") => parse_assistant(&v),
        Some("user") => parse_tool_results(&v),
        Some("rate_limit_event") => vec![StreamEvent::RateLimit {
            resets_at: v.pointer("/rate_limit_info/unifiedWindows/five_hour/resetsAt").and_then(Value::as_i64),
            utilization: v.pointer("/rate_limit_info/unifiedWindows/five_hour/utilization").and_then(Value::as_f64),
        }],
        Some("result") => vec![parse_result(&v)],
        _ => vec![],
    }
}

fn parse_system(v: &Value) -> Option<StreamEvent> {
    match v.get("subtype").and_then(Value::as_str)? {
        "init" => Some(StreamEvent::Init { session_id: s(v, "session_id"), model: s(v, "model") }),
        "post_turn_summary" => Some(StreamEvent::TurnSummary {
            category: s(v, "status_category"),
            detail: s(v, "status_detail"),
            needs_action: s(v, "needs_action"),
        }),
        _ => None,
    }
}

fn parse_stream_event(v: &Value) -> Option<StreamEvent> {
    let ev = v.get("event")?;
    match ev.get("type").and_then(Value::as_str)? {
        "message_start" => Some(StreamEvent::MessageStart),
        "content_block_delta" => {
            let delta = ev.get("delta")?;
            (delta.get("type").and_then(Value::as_str) == Some("text_delta"))
                .then(|| StreamEvent::TextDelta { text: s(delta, "text") })
        }
        _ => None,
    }
}

fn content_blocks(v: &Value) -> &[Value] {
    v.pointer("/message/content").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn parse_assistant(v: &Value) -> Vec<StreamEvent> {
    let subagent = from_subagent(v);
    content_blocks(v)
        .iter()
        .filter_map(|b| match b.get("type").and_then(Value::as_str)? {
            "text" if !subagent => {
                let text = s(b, "text");
                (!text.trim().is_empty()).then_some(StreamEvent::AssistantText { text })
            }
            "tool_use" if !subagent && b["name"] == "TodoWrite" => {
                Some(StreamEvent::WorkerPlan(worker_steps(&b["input"]["todos"], "content")))
            }
            "tool_use" => Some(StreamEvent::ToolUse {
                id: s(b, "id"),
                name: s(b, "name"),
                input: b.get("input").cloned().unwrap_or(Value::Null),
            }),
            _ => None,
        })
        .collect()
}

fn parse_tool_results(v: &Value) -> Vec<StreamEvent> {
    content_blocks(v)
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        .map(|b| StreamEvent::ToolResult {
            tool_use_id: s(b, "tool_use_id"),
            is_error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            text: tool_result_text(b.get("content")),
        })
        .collect()
}

fn tool_result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(t)) => t.clone(),
        Some(Value::Array(parts)) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn parse_result(v: &Value) -> StreamEvent {
    let is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(true);
    let text = match v.get("result").and_then(Value::as_str) {
        Some(t) => t.to_string(),
        None => v
            .get("errors")
            .and_then(Value::as_array)
            .map(|errs| errs.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default(),
    };
    StreamEvent::Result {
        ok: !is_error,
        text,
        cost_usd: v.get("total_cost_usd").and_then(Value::as_f64).unwrap_or(0.0),
        session_id: v.get("session_id").and_then(Value::as_str).map(String::from),
        permission_denials: v.get("permission_denials").and_then(Value::as_array).map_or(0, Vec::len),
    }
}

/// resume しようとした会話が無い（消された・作られる前に落ちた）ことを示す文言か
pub fn is_missing_conversation(text: &str) -> bool {
    text.contains("No conversation found")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plans_normalize_codex_acp_and_parent_todos_without_counting_partial_data() {
        let codex = worker_steps(&json!([{"step":"在庫確認","status":"inProgress"}]), "step");
        let entries = json!([{"content":"在庫確認","status":"in_progress"}]);
        assert_eq!(codex.len(), 1);
        assert_eq!(worker_steps(&entries, "content"), codex);
        let mut data = json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","name":"TodoWrite","input":{"todos":entries}}
        ]}});
        assert_eq!(parse_line(&data.to_string()), vec![StreamEvent::WorkerPlan(codex)]);
        data["parent_tool_use_id"] = json!("child");
        assert!(matches!(parse_line(&data.to_string()).as_slice(), [StreamEvent::ToolUse { .. }]));
        assert!(worker_steps(&json!([{"step":"集計","status":"completed"},{}]), "step").is_empty());
        assert!(worker_steps(&json!([{"step":"集計","status":"unknown"}]), "step").is_empty());
    }

    #[test]
    fn init_and_ignored_system_lines() {
        let init = r#"{"type":"system","subtype":"init","session_id":"s1","model":"claude-opus","permissionMode":"default","tools":["Bash"],"mcp_servers":[{"name":"belph","status":"connected"}]}"#;
        assert_eq!(parse_line(init), vec![StreamEvent::Init { session_id: "s1".into(), model: "claude-opus".into() }]);
        assert!(parse_line(r#"{"type":"system","subtype":"hook_started","hook_id":"x"}"#).is_empty());
        assert!(parse_line(r#"{"type":"system","subtype":"status","status":"x"}"#).is_empty());
    }

    #[test]
    fn unknown_or_broken_lines_are_ignored() {
        assert!(parse_line("").is_empty());
        assert!(parse_line("No conversation found with session ID: x").is_empty());
        assert!(parse_line(r#"{"type":"something_new"}"#).is_empty());
    }

    #[test]
    fn partial_messages_yield_message_start_and_text_deltas_only() {
        let start = r#"{"type":"stream_event","event":{"type":"message_start","message":{}},"parent_tool_use_id":null}"#;
        let delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"こん"}}}"#;
        let json_delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{"}}}"#;
        let sub = r#"{"type":"stream_event","event":{"type":"message_start"},"parent_tool_use_id":"toolu_1"}"#;
        assert_eq!(parse_line(start), vec![StreamEvent::MessageStart]);
        assert_eq!(parse_line(delta), vec![StreamEvent::TextDelta { text: "こん".into() }]);
        assert!(parse_line(json_delta).is_empty());
        assert!(parse_line(sub).is_empty());
    }

    #[test]
    fn assistant_message_splits_text_and_tool_use_and_skips_thinking() {
        let line = json!({"type":"assistant","message":{"content":[
            {"type":"thinking","thinking":"…"},
            {"type":"text","text":"チケットにしますね"},
            {"type":"tool_use","id":"toolu_1","name":"mcp__belph__create_task","input":{"title":"請求書"}}
        ]},"parent_tool_use_id":null})
        .to_string();
        assert_eq!(
            parse_line(&line),
            vec![
                StreamEvent::AssistantText { text: "チケットにしますね".into() },
                StreamEvent::ToolUse { id: "toolu_1".into(), name: "mcp__belph__create_task".into(), input: json!({"title":"請求書"}) },
            ]
        );
    }

    #[test]
    fn tool_result_accepts_string_or_text_parts() {
        let line = json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"a","content":"ok","is_error":false},
            {"type":"tool_result","tool_use_id":"b","content":[{"type":"text","text":"x"},{"type":"text","text":"y"}],"is_error":true}
        ]}})
        .to_string();
        assert_eq!(
            parse_line(&line),
            vec![
                StreamEvent::ToolResult { tool_use_id: "a".into(), is_error: false, text: "ok".into() },
                StreamEvent::ToolResult { tool_use_id: "b".into(), is_error: true, text: "x\ny".into() },
            ]
        );
    }

    #[test]
    fn rate_limit_and_turn_summary() {
        let rl = r#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"five_hour":{"utilization":0.42,"resetsAt":1791540226}}}}"#;
        assert_eq!(parse_line(rl), vec![StreamEvent::RateLimit { utilization: Some(0.42), resets_at: Some(1791540226) }]);
        assert_eq!(parse_line(r#"{"type":"rate_limit_event","rate_limit_info":{}}"#), vec![StreamEvent::RateLimit { utilization: None, resets_at: None }]);

        let sum = r#"{"type":"system","subtype":"post_turn_summary","status_category":"completed","status_detail":"1+1の答え: 2","needs_action":""}"#;
        assert_eq!(
            parse_line(sum),
            vec![StreamEvent::TurnSummary { category: "completed".into(), detail: "1+1の答え: 2".into(), needs_action: "".into() }]
        );
    }

    #[test]
    fn result_success_and_error_variants() {
        let ok = r#"{"type":"result","subtype":"success","is_error":false,"result":"2","session_id":"s1","total_cost_usd":0.0094,"num_turns":1,"permission_denials":[]}"#;
        assert_eq!(
            parse_line(ok),
            vec![StreamEvent::Result { ok: true, text: "2".into(), cost_usd: 0.0094, session_id: Some("s1".into()), permission_denials: 0 }]
        );
        // API エラーでも subtype は success のことがある → is_error を正とする
        let api_err = r#"{"type":"result","subtype":"success","is_error":true,"result":"There's an issue with the selected model","total_cost_usd":0,"permission_denials":[{"tool_name":"Bash"}]}"#;
        let StreamEvent::Result { ok, permission_denials, .. } = &parse_line(api_err)[0] else { panic!() };
        assert!(!ok);
        assert_eq!(*permission_denials, 1);

        let missing = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"x","total_cost_usd":0,"permission_denials":[],"errors":["No conversation found with session ID: x"]}"#;
        let StreamEvent::Result { ok, text, .. } = &parse_line(missing)[0] else { panic!() };
        assert!(!ok);
        assert!(is_missing_conversation(text));
    }
}
