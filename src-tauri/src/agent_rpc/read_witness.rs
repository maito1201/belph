//! 自動再読が成功し、モデルへ渡った全文を確認できたときだけ比較に使う。
//! ファイルを開き直さず、通知を処理した後は本文もプレビューも持たない。

use super::{AcpTool, AgentProvider, OpenCodeIntent, Turn, runner::EvidenceRead};
use serde_json::Value;

// 外部パス申請には offset/limit が付かない。申請前後に届く本来の引数で判定する。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Input {
    Pending,
    Whole,
    Invalid,
}

impl Input {
    // AcpTool::parse で型、対象、locations を確認済み。
    pub(super) fn from_raw(raw: &Value) -> Self {
        if raw.get("offset").is_some() || raw.get("limit").is_some() {
            Self::Invalid
        } else if raw.get("filePath").is_some() {
            Self::Whole
        } else {
            Self::Pending
        }
    }

    pub(super) fn then(self, next: Self) -> Self {
        match (self, next) {
            (Self::Pending, Self::Whole) => Self::Whole,
            _ => Self::Invalid,
        }
    }

    // 戻り値は再読の対象が同じか。部分読みの許可と全文の照合可否は区別する。
    pub(super) fn observe_progress(&mut self, params: &Value, path: Option<&str>) -> bool {
        let update = &params["update"];
        let Some(tool) = AcpTool::parse(update, 0).filter(|tool| {
            update["sessionUpdate"] == "tool_call_update"
                && update["status"] == "in_progress"
                && tool.intent == OpenCodeIntent::Read
                && tool.path.as_deref() == path
        }) else {
            *self = Self::Invalid;
            return false;
        };
        *self = if params.as_object().is_some_and(|o| o.len() == 2) {
            self.then(tool.read_input)
        } else {
            Self::Invalid
        };
        true
    }
}

pub(super) struct Call {
    input: Input,
    path: String,
    ticket: EvidenceRead,
}

impl Turn {
    pub(super) fn begin_read_witness(
        &mut self,
        id: Option<&str>,
        input: Input,
        path: &str,
        grant: &str,
    ) {
        // 後続の部分読みや失敗でも、先に読んだ版を最新扱いしない。
        let session = AgentProvider::OpenCode.session_id(&self.session);
        let Some(ticket) = self.read_grants.begin_evidence_read(path, grant, &session) else {
            return;
        };
        self.read_witnesses.retain(|_, call| call.path != path);
        if input != Input::Invalid
            && let Some(id) = id
        {
            self.read_witnesses.insert(
                id.into(),
                Call {
                    input,
                    path: path.into(),
                    ticket,
                },
            );
        } else {
            ticket.invalidate();
        }
    }
}

impl Call {
    pub(super) fn invalidate(self) {
        self.ticket.invalidate();
    }

    // 親セッションと操作 ID は Turn::acp_call_id で照合済み。
    pub(super) fn observe(&mut self, params: &Value) {
        if self.input == Input::Pending {
            self.input.observe_progress(params, Some(&self.path));
            if self.input == Input::Whole {
                return;
            }
        }
        // 終了後も次の再読まで ID を残す。成功の重複や遅れて届いた失敗で取り消す。
        let input = std::mem::replace(&mut self.input, Input::Invalid);
        if input == Input::Whole
            && let Some(text) = full_text(params, &self.path)
        {
            self.ticket.finish(text);
        } else {
            self.ticket.invalidate();
        }
    }
}

// OpenCode 1.19.6 の read。終了通知には kind・rawInput・locations が無い。
// 未知の追加対象、子セッション、付随して読み込んだ指示ファイル等は比較から外す。
fn full_text<'a>(params: &'a Value, path: &str) -> Option<&'a str> {
    let update = &params["update"];
    let raw = &update["rawOutput"];
    let [item] = update["content"].as_array()?.as_slice() else {
        return None;
    };
    let text = item["content"]["text"].as_str()?;
    if params.as_object()?.len() != 2
        || update.as_object()?.len() != 6
        || update["sessionUpdate"] != "tool_call_update"
        || update["status"] != "completed"
        || update["title"].as_str()?.trim().is_empty()
        || item.as_object()?.len() != 2
        || item["type"] != "content"
        || item["content"].as_object()?.len() != 2
        || item["content"]["type"] != "text"
        || raw.as_object()?.len() != 2
        || text.is_empty()
    {
        return None;
    }
    let lines = text.split('\n').count();
    let meta = &raw["metadata"];
    let display = &meta["display"];
    if lines > 2000
        || meta.as_object()?.len() != 4
        || meta["truncated"] != false
        || !meta["loaded"].as_array()?.is_empty()
        || !meta["preview"]
            .as_str()?
            .split('\n')
            .eq(text.split('\n').take(20))
        || display.as_object()?.len() != 7
        || display["type"] != "file"
        || display["path"] != path
        || display["text"] != text
        || display["truncated"] != false
        || display["lineStart"] != 1
        || display["lineEnd"] != lines
        || display["totalLines"] != lines
    {
        return None;
    }
    // モデルの入力は display.text ではなく行番号付きの output。
    // 行単位の切り詰めでは両方の truncated が false のままになる。
    let mut output = raw["output"]
        .as_str()?
        .strip_prefix(&format!(
            "<path>{path}</path>\n<type>file</type>\n<content>\n"
        ))?
        .strip_suffix(&format!(
            "\n\n(End of file - total {lines} lines)\n</content>"
        ))?
        .split('\n');
    for (i, line) in text.split('\n').enumerate() {
        let (number, body) = output.next()?.split_once(": ")?;
        if number != (i + 1).to_string()
            || body != line
            || line.encode_utf16().count() > 2000
            || line.contains("... (line truncated to 2000 chars)")
        {
            return None;
        }
    }
    output.next().is_none().then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PATH: &str = "/shop/stock.csv";

    fn completed(text: &str) -> Value {
        let rows = text.split('\n').collect::<Vec<_>>();
        let n = rows.len();
        let numbered = rows
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}: {s}", i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        json!({"sessionId":"books","update":{
            "sessionUpdate":"tool_call_update","toolCallId":"read-1","status":"completed",
            "title":"shop/stock.csv","content":[{"type":"content","content":{"type":"text","text":text}}],
            "rawOutput":{
                "output":format!("<path>{PATH}</path>\n<type>file</type>\n<content>\n{numbered}\n\n(End of file - total {n} lines)\n</content>"),
                "metadata":{"truncated":false,"loaded":[],"preview":rows[..n.min(20)].join("\n"),
                    "display":{"type":"file","path":PATH,"text":text,"lineStart":1,
                        "lineEnd":n,"totalLines":n,"truncated":false}}
            }
        }})
    }

    #[test]
    fn text_keeps_blank_rows_and_does_not_stop_at_preview() {
        let long = "書籍,18\n".repeat(24);
        for text in ["雑誌,7\n書籍,18", "先頭\n\n末尾\n", long.as_str()] {
            assert_eq!(full_text(&completed(text), PATH), Some(text));
        }
    }

    #[test]
    fn conflicting_or_partial_results_never_identify_a_version() {
        let good = completed("雑誌,7\n書籍,18");
        for (pointer, value) in [
            ("/update/status", json!("failed")),
            ("/update/status", json!("cancelled")),
            ("/update/content/0/content/text", json!("別の本文")),
            ("/update/rawOutput/output", json!("別の本文")),
            ("/update/rawOutput/metadata/preview", json!("別の本文")),
            ("/update/rawOutput/metadata/truncated", json!(true)),
            ("/update/rawOutput/metadata/loaded", json!(["/other"])),
            (
                "/update/rawOutput/metadata/display/type",
                json!("directory"),
            ),
            ("/update/rawOutput/metadata/display/path", json!("/other")),
            ("/update/rawOutput/metadata/display/lineStart", json!(2)),
            ("/update/rawOutput/metadata/display/lineEnd", json!(1)),
            ("/update/rawOutput/metadata/display/totalLines", json!(3)),
            ("/update/rawOutput/metadata/display/truncated", json!(true)),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(pointer).unwrap() = value;
            assert!(full_text(&bad, PATH).is_none(), "{pointer}");
        }
        for (key, value) in [
            ("_meta", json!({"opencode/child-session":"child"})),
            ("locations", json!([{"path":"/other"}])),
            ("rawInput", json!({"filePath":PATH,"offset":1})),
        ] {
            let mut bad = good.clone();
            bad["update"][key] = value;
            assert!(full_text(&bad, PATH).is_none(), "{key}");
        }
        let clipped = format!("{}... (line truncated to 2000 chars)", "x".repeat(2000));
        assert!(full_text(&completed(&clipped), PATH).is_none());
        assert!(full_text(&completed(""), PATH).is_none());
    }

    #[test]
    fn full_input_must_arrive_exactly_once_even_if_permission_comes_first() {
        let start = json!({"sessionId":"books","update":{"sessionUpdate":"tool_call","status":"pending",
            "toolCallId":"read-1","kind":"read","title":"read","rawInput":{},"locations":[]}});
        let progress = json!({"sessionId":"books","update":{"sessionUpdate":"tool_call_update",
            "status":"in_progress","toolCallId":"read-1","kind":"read","title":"read",
            "rawInput":{"filePath":PATH},"locations":[{"path":PATH}]}});
        for extra in [None, Some("offset"), Some("limit")] {
            let mut event = progress.clone();
            if let Some(key) = extra {
                event["update"]["rawInput"][key] = json!(1);
            }
            let mut turn = Turn {
                session: "books".into(),
                ..Turn::default()
            };
            turn.observe_acp_tool(&start);
            let mut late = turn.acp_pending["read-1"].read_input;
            turn.observe_acp_tool(&event);
            late.observe_progress(&event, Some(PATH));
            assert_eq!(late == Input::Whole, extra.is_none());
            assert!(turn.acp_pending["read-1"].read_input == late);
            late.observe_progress(&progress, Some(PATH));
            turn.observe_acp_tool(&progress);
            assert!(late == Input::Invalid && turn.acp_pending["read-1"].read_input == late);
        }
    }

    #[test]
    fn only_the_latest_authorized_parent_call_can_supply_a_read() -> anyhow::Result<()> {
        use crate::{
            models::{Executor, NewTask, TaskStatus},
            runner::{RunControl, RunRegistry},
            store::Store,
        };
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let file = dir.path().join("stock.csv");
        let path = file.to_str().unwrap();
        std::fs::write(&file, "雑誌,7")?;
        let session = "opencode:books";
        let runs = RunRegistry::new();
        let control = RunControl::new();
        let generation = control.generation();
        let mut task = Store::open_in_memory()?.create_task(NewTask {
            title: "棚卸し".into(),
            ..Default::default()
        })?;
        task.status = TaskStatus::Running;
        task.executor = Executor::Background;
        task.session_id = Some(session.into());
        runs.try_register_task(task.id, control.clone()).unwrap();
        let mut turn = Turn {
            session: "books".into(),
            ..Turn::default()
        };
        turn.read_grants
            .set_for_session(path.into(), file.canonicalize()?, session.into());
        *control.reads.lock().unwrap() = std::sync::Arc::downgrade(&turn.read_grants);
        let (grant, _) = turn.read_grants.target(path).unwrap();
        let begin =
            |turn: &mut Turn, id| turn.begin_read_witness(Some(id), Input::Whole, path, &grant);
        let cited = || runs.source_read(&task, generation).is_some();

        begin(&mut turn, "before");
        assert!(turn.read_witnesses.is_empty());
        runs.remember_denied_edit(
            task.id,
            generation,
            "edit",
            session.into(),
            path,
            Some(&grant),
        );
        runs.track_feedback(task.id, generation, 1, session, "edit");
        let mut event = completed("雑誌,7");
        let raw = &mut event["update"]["rawOutput"];
        raw["output"] = json!(raw["output"].as_str().unwrap().replace(PATH, path));
        raw["metadata"]["display"]["path"] = json!(path);
        begin(&mut turn, "read-1");
        begin(&mut turn, "read-2");
        turn.observe_acp_tool(&event);
        assert!(!cited());
        event["update"]["toolCallId"] = json!("read-2");
        event["sessionId"] = json!("other");
        turn.observe_acp_tool(&event);
        assert!(!cited());
        event["sessionId"] = json!("books");
        turn.observe_acp_tool(&event);
        assert!(cited());
        turn.observe_acp_tool(&event);
        assert!(!cited(), "成功の重複");
        begin(&mut turn, "read-3");
        event["update"]["toolCallId"] = json!("read-3");
        turn.observe_acp_tool(&event);
        assert!(cited());
        event["update"]["status"] = json!("failed");
        turn.observe_acp_tool(&event);
        assert!(!cited(), "完了後の失敗");
        begin(&mut turn, "read-4");
        event["update"]["toolCallId"] = json!("read-4");
        event["update"]["status"] = json!("completed");
        event["update"]["_meta"] = json!({"opencode/child-session":"child"});
        turn.observe_acp_tool(&event);
        event["update"].as_object_mut().unwrap().remove("_meta");
        turn.observe_acp_tool(&event);
        assert!(!cited(), "子処理と同じ ID での復活");
        Ok(())
    }
}
