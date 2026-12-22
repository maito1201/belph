//! `claude agents --json` の監視。担当: Agent B（claude engine）
//! 出力例: [{"pid":74557,"cwd":"/path","kind":"interactive","startedAt":1791540226272,
//!           "sessionId":"abbc…","name":"acme-api-87","status":"idle"|"busy"}]

use crate::models::ClaudeSession;
use crate::state::Core;
use anyhow::{anyhow, bail, Context};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

pub fn parse_agents_json(s: &str) -> Vec<ClaudeSession> {
    let list = match serde_json::from_str::<Value>(s) {
        Ok(Value::Array(list)) => list,
        Ok(_) | Err(_) => {
            log::warn!("claude agents --json の出力を解釈できません");
            return vec![];
        }
    };
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(String::from);
    let int = |v: &Value, k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
    list.iter()
        .filter_map(|v| {
            Some(ClaudeSession {
                session_id: text(v, "sessionId").filter(|s| !s.is_empty())?,
                pid: int(v, "pid"),
                cwd: text(v, "cwd").unwrap_or_default(),
                kind: text(v, "kind").unwrap_or_default(),
                name: text(v, "name").filter(|s| !s.is_empty()),
                status: text(v, "status").unwrap_or_default(),
                started_at: int(v, "startedAt"),
                task_id: None,
            })
        })
        .collect()
}

/// セッションを今使っているプロセスの種類
#[derive(Debug, Clone, PartialEq)]
pub enum Holder {
    /// Claude Desktop が開いている
    Desktop,
    /// ターミナルなど Desktop 以外。名前（無ければ作業ディレクトリ）
    Other(String),
}

/// Claude Desktop が起動した claude は、Desktop のサポートフォルダ配下の実行ファイルで動く
#[cfg(unix)]
const DESKTOP_CLAUDE_DIR: &str = "/Library/Application Support/Claude/claude-code/";
/// Windows では %APPDATA%\Claude\claude-code\<版>\…\claude.exe（2.1.353 で確認）
#[cfg(windows)]
const DESKTOP_CLAUDE_DIR: &str = "\\Claude\\claude-code\\";

/// sid のセッションを使っているプロセスがあれば、それが Desktop かどうかを返す
pub fn holder_of(list: &[ClaudeSession], sid: &str, exe_of: impl Fn(i64) -> Option<PathBuf>) -> Option<Holder> {
    let s = list.iter().find(|s| s.session_id == sid)?;
    let by_desktop = exe_of(s.pid).is_some_and(|p| p.to_string_lossy().contains(DESKTOP_CLAUDE_DIR));
    Some(if by_desktop { Holder::Desktop } else { Holder::Other(s.name.clone().unwrap_or_else(|| s.cwd.clone())) })
}

/// プロセスの実行ファイルのパス。分からなければ None
#[cfg(target_os = "macos")]
pub fn executable_path(pid: i64) -> Option<PathBuf> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut buf = vec![0u8; 4096];
    // SAFETY: buf の長さを渡しており、書かれたバイト数だけを読む
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(PathBuf::from(String::from_utf8_lossy(&buf).into_owned()))
}

#[cfg(windows)]
pub fn executable_path(pid: i64) -> Option<PathBuf> {
    crate::winproc::executable_path(u32::try_from(pid).ok()?)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn executable_path(_pid: i64) -> Option<PathBuf> {
    None
}

/// 1回取得して core.sessions を更新し、変化があれば通知する。task_id は store から引く
pub async fn poll_once(core: &Core) -> anyhow::Result<()> {
    let mut cmd = core.env.claude_command()?;
    cmd.args(["agents", "--json"]).current_dir(&core.env.home).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .map_err(|_| anyhow!("claude agents が10秒以内に終わりませんでした"))?
        .context("claude agents を実行できません")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("claude agents が失敗しました: {}", err.trim());
    }
    apply_sessions(core, parse_agents_json(&String::from_utf8_lossy(&out.stdout)))?;
    Ok(())
}

/// タスクとの紐づけを付けて保存する。変化があれば通知して true
pub(crate) fn apply_sessions(core: &Core, mut list: Vec<ClaudeSession>) -> anyhow::Result<bool> {
    for s in &mut list {
        s.task_id = core.store.find_task_by_session(&s.session_id)?.map(|t| t.id);
    }
    {
        let mut cur = core.sessions.lock().unwrap();
        if *cur == list {
            return Ok(false);
        }
        *cur = list;
    }
    core.emit_sessions();
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events;
    use crate::models::{NewTask, TaskPatch};

    const SAMPLE: &str = r#"[
      {"pid":74557,"cwd":"/repo","kind":"interactive","startedAt":1791540226272,"sessionId":"abbc","name":"acme-api-87","status":"idle"},
      {"pid":1,"cwd":"/w","kind":"background","startedAt":1,"sessionId":"s-task","status":"busy"},
      {"pid":2,"cwd":"/w","kind":"interactive","startedAt":2,"name":"no id"}
    ]"#;

    #[test]
    fn parse_agents_json_reads_fields_and_skips_entries_without_session() {
        let list = parse_agents_json(SAMPLE);
        assert_eq!(list.len(), 2);
        assert_eq!(
            list[0],
            ClaudeSession {
                session_id: "abbc".into(),
                pid: 74557,
                cwd: "/repo".into(),
                kind: "interactive".into(),
                name: Some("acme-api-87".into()),
                status: "idle".into(),
                started_at: 1791540226272,
                task_id: None,
            }
        );
        assert_eq!(list[1].name, None);
        assert_eq!(list[1].status, "busy");
    }

    #[test]
    fn holder_of_tells_desktop_from_other_holders() {
        let list = parse_agents_json(SAMPLE);
        #[cfg(unix)]
        let desktop = |_| Some(PathBuf::from("/Users/me/Library/Application Support/Claude/claude-code/2.1.295/x/claude.app/Contents/MacOS/claude"));
        #[cfg(windows)]
        let desktop = |_| Some(PathBuf::from(r"C:\Users\me\AppData\Roaming\Claude\claude-code\2.1.353\f5626b3f7bde\claude.exe"));
        assert_eq!(holder_of(&list, "abbc", desktop), Some(Holder::Desktop));
        let terminal = |_| Some(PathBuf::from("/Users/me/.local/share/claude/versions/2.1.299"));
        assert_eq!(holder_of(&list, "abbc", terminal), Some(Holder::Other("acme-api-87".into())));
        // 実行ファイルが分からなければ Desktop とはみなさない。名前が無ければ作業ディレクトリ
        assert_eq!(holder_of(&list, "s-task", |_| None), Some(Holder::Other("/w".into())));
        assert_eq!(holder_of(&list, "nobody", desktop), None);
    }

    #[test]
    fn executable_path_of_this_process() {
        let me = std::env::current_exe().unwrap();
        assert_eq!(executable_path(std::process::id() as i64).unwrap().canonicalize().unwrap(), me.canonicalize().unwrap());
        assert_eq!(executable_path(-1), None);
    }

    #[test]
    fn parse_agents_json_tolerates_garbage() {
        assert!(parse_agents_json("").is_empty());
        assert!(parse_agents_json("{\"error\":1}").is_empty());
        assert!(parse_agents_json("[]").is_empty());
    }

    #[test]
    fn apply_sessions_links_tasks_and_emits_only_on_change() {
        let (core, sink) = crate::state::testing::core_with_sink();
        let t = core.store.create_task(NewTask { title: "x".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { session_id: Some("s-task".into()), ..Default::default() }).unwrap();

        assert!(apply_sessions(&core, parse_agents_json(SAMPLE)).unwrap());
        let cur = core.sessions.lock().unwrap().clone();
        assert_eq!(cur[0].task_id, None);
        assert_eq!(cur[1].task_id, Some(t.id));
        assert!(!apply_sessions(&core, parse_agents_json(SAMPLE)).unwrap());
        let emits = sink.names().iter().filter(|n| *n == events::SESSIONS_CHANGED).count();
        assert_eq!(emits, 1);
    }
}
