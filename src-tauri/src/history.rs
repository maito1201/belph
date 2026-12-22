//! ~/.claude/history.jsonl（Claude Code に打ったプロンプトの履歴）の集計。担当: Agent C
//! 1行: {"display":"…","pastedContents":{},"timestamp":1769566470217,"project":"/path","sessionId":"…"}
//! 秘書が初回インタビューで「普段 AI に何を任せているか」を掴むために使う。
//! 生のプロンプト全文は渡さない: プロジェクト別の件数・最終利用・直近の発言の冒頭（80字まで、各5件まで）だけ。

use crate::approvals::truncate_chars;
use anyhow::Context;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

const MAX_PROJECTS: usize = 15;
const MAX_COMMANDS: usize = 10;
const SAMPLES_PER_PROJECT: usize = 5;
const SAMPLE_CHARS: usize = 80;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

pub fn default_history_path(home: &Path) -> PathBuf {
    home.join(".claude").join("history.jsonl")
}

#[derive(Deserialize)]
struct Line {
    #[serde(default)]
    display: String,
    timestamp: i64,
    #[serde(default)]
    project: Option<String>,
}

#[derive(Default)]
struct ProjectAgg {
    count: u64,
    last_ms: i64,
    /// (timestamp, display)
    recent: Vec<(i64, String)>,
}

pub fn analyze(path: &Path, days: i64, now_ms: i64) -> anyhow::Result<Value> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(json!({
                "days": days, "total": 0, "projects": [], "slashCommands": [],
                "note": "履歴ファイルがありません",
            }));
        }
        Err(e) => return Err(e).with_context(|| format!("{} を開けません", path.display())),
    };
    let since_ms = now_ms - days * DAY_MS;
    let mut total = 0u64;
    let mut skipped = 0u64;
    let mut projects: HashMap<String, ProjectAgg> = HashMap::new();
    let mut commands: HashMap<String, u64> = HashMap::new();

    for raw in BufReader::new(file).split(b'\n') {
        let raw = raw.with_context(|| format!("{} を読めません", path.display()))?;
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(line) = serde_json::from_slice::<Line>(&raw) else {
            skipped += 1;
            continue;
        };
        if line.timestamp < since_ms {
            continue;
        }
        total += 1;
        if let Some(cmd) = slash_command(&line.display) {
            *commands.entry(cmd.to_string()).or_default() += 1;
        }
        let key = line.project.filter(|p| !p.is_empty()).unwrap_or_else(|| "(不明)".into());
        let agg = projects.entry(key).or_default();
        agg.count += 1;
        agg.last_ms = agg.last_ms.max(line.timestamp);
        if !line.display.trim().is_empty() {
            push_recent(&mut agg.recent, line.timestamp, &line.display);
        }
    }

    Ok(json!({
        "days": days,
        "total": total,
        "skippedLines": skipped,
        "projects": project_summaries(projects),
        "slashCommands": top_commands(commands),
    }))
}

/// 直近 SAMPLES_PER_PROJECT 件だけ（切り詰め済みで）持つ
fn push_recent(recent: &mut Vec<(i64, String)>, ts: i64, display: &str) {
    recent.push((ts, truncate_chars(display.trim(), SAMPLE_CHARS)));
    if recent.len() > SAMPLES_PER_PROJECT {
        recent.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
        recent.truncate(SAMPLES_PER_PROJECT);
    }
}

fn slash_command(display: &str) -> Option<&str> {
    let first = display.split_whitespace().next()?;
    (first.starts_with('/') && first.len() > 1).then_some(first)
}

fn project_summaries(projects: HashMap<String, ProjectAgg>) -> Vec<Value> {
    let mut list: Vec<(String, ProjectAgg)> = projects.into_iter().collect();
    list.sort_by(|a, b| b.1.count.cmp(&a.1.count).then(b.1.last_ms.cmp(&a.1.last_ms)));
    list.into_iter()
        .take(MAX_PROJECTS)
        .map(|(project, mut agg)| {
            agg.recent.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
            let samples: Vec<String> = agg.recent.into_iter().map(|(_, d)| d).collect();
            json!({ "project": project, "count": agg.count, "lastUsed": rfc3339(agg.last_ms), "samples": samples })
        })
        .collect()
}

fn top_commands(commands: HashMap<String, u64>) -> Vec<Value> {
    let mut list: Vec<(String, u64)> = commands.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    list.into_iter().take(MAX_COMMANDS).map(|(command, count)| json!({ "command": command, "count": count })).collect()
}

fn rfc3339(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms).single().map(|t| t.to_rfc3339()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const NOW: i64 = 1_800_000_000_000;

    fn line(display: &str, ago_days: i64, project: &str) -> String {
        json!({"display": display, "pastedContents": {}, "timestamp": NOW - ago_days * DAY_MS, "project": project, "sessionId": "s"})
            .to_string()
    }

    fn write(lines: &[String]) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(f, "{}", lines.join("\n")).unwrap();
        f
    }

    #[test]
    fn missing_file_returns_note() {
        let dir = tempfile::tempdir().unwrap();
        let v = analyze(&dir.path().join("none.jsonl"), 30, NOW).unwrap();
        assert_eq!(v["total"], 0);
        assert_eq!(v["note"], "履歴ファイルがありません");
        assert_eq!(v["projects"], json!([]));
    }

    #[test]
    fn aggregates_projects_within_period_and_skips_broken_lines() {
        let f = write(&[
            line("PR のレビュー", 1, "/p/api"),
            line("テスト直して", 2, "/p/api"),
            line("古い話", 40, "/p/api"),
            "{壊れた行".into(),
            line("資料まとめ", 3, "/p/docs"),
        ]);
        let v = analyze(f.path(), 30, NOW).unwrap();
        assert_eq!(v["days"], 30);
        assert_eq!(v["total"], 3);
        assert_eq!(v["skippedLines"], 1);
        let projects = v["projects"].as_array().unwrap();
        assert_eq!(projects[0]["project"], "/p/api");
        assert_eq!(projects[0]["count"], 2);
        assert_eq!(projects[0]["samples"], json!(["PR のレビュー", "テスト直して"]));
        assert_eq!(projects[0]["lastUsed"], rfc3339(NOW - DAY_MS));
        assert_eq!(projects[1]["project"], "/p/docs");
    }

    #[test]
    fn keeps_only_five_truncated_latest_samples() {
        let long = "あ".repeat(100);
        let mut lines: Vec<String> = (1..=7).map(|i| line(&format!("依頼{i}"), i, "/p")).collect();
        lines.push(line(&long, 0, "/p"));
        let v = analyze(write(&lines).path(), 30, NOW).unwrap();
        let samples = v["projects"][0]["samples"].as_array().unwrap();
        assert_eq!(samples.len(), 5);
        assert_eq!(samples[0], format!("{}…", "あ".repeat(80)));
        assert_eq!(samples[1], "依頼1");
        assert_eq!(samples[4], "依頼4");
    }

    #[test]
    fn counts_slash_commands_by_first_word() {
        let f = write(&[
            line("/review 123", 1, "/p"),
            line("/review", 1, "/p"),
            line("/clear", 1, "/p"),
            line("普通の発言 /notcmd", 1, "/p"),
            line("/", 1, "/p"),
        ]);
        let v = analyze(f.path(), 30, NOW).unwrap();
        assert_eq!(v["slashCommands"], json!([{"command": "/review", "count": 2}, {"command": "/clear", "count": 1}]));
    }
}
