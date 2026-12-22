//! 検品のチェックリスト。担当: Agent B（claude engine）
//! 確認役は項目ごとに「何をどう確かめたか」と「結果・根拠」を submit_pr_check で出す。
//! マージ可否は Belph が決める（ng が1つでもあれば要修正）。確認役の文章から読み取らない。
//! 確認役が「コードを読んだ」だけでマージ可と言い、何をどう確かめたか分からず信用できなかった

use crate::models::{CheckResult, CheckStatus, ChecklistItem, PrCheck};
use anyhow::{bail, Result};
use std::collections::HashSet;


fn item(id: &str, title: &str, how: &str) -> ChecklistItem {
    ChecklistItem { id: id.into(), title: title.into(), how: how.into(), repos: vec![], enabled: true }
}

/// 初期のチェックリスト。確認役が確かめる段階の受け入れ要件の初期値になる（phases::default_rules）。画面で編集できる
pub fn default_items() -> Vec<ChecklistItem> {
    vec![
        item(
            "outcome",
            "アウトカムを満たす",
            "アウトカムの要件を1つずつ挙げ、満たすコード（ファイル:行）・テスト・動作確認の結果を対応させる。根拠を示せない要件があれば ng。\n\
             アウトカムは事業の前進など高い視座で判断する。場当たり的なパッチは、Issue 本文や PR 説明の通りの内容であっても拒絶する。\n\
             例: エラー通知を消すためにエラーを握りつぶすようなパッチは拒絶する。\n\
             変更の前提にしている事実（件数・使われ方・既存データの状態など）は、出所・環境（本番か開発か）・確かめた日を示し、PR 説明の記述と一致することを確かめる。\
             食い違えば ng。本番の権限などが無くて確かめられない前提は human。",
        ),
        item(
            "system",
            "システム全体で壊れない（クライアント・API・バッチ）",
            "変更した API・proto・DB スキーマ・イベント・共有の関数や設定を列挙する。それを使う側（アプリ・管理画面・API・バッチ）を、利用者の CLAUDE.md と、そこで案内されている文書にあるシステム構成から特定する。\
             使う側のリポジトリごとにローカルの clone を既定ブランチの最新で検索し、呼び出し箇所ごとに、今のクライアントと配布済みの旧版クライアントで壊れないことを確かめる。\
             見たリポジトリ・検索語・該当箇所（ファイル:行）・判断を書く。使う側が無いと判断した時も、検索語と結果を書く。",
        ),
        item(
            "edge",
            "条件分岐・既存データで壊れない",
            "追加・変更した分岐ごとに、NULL・空・権限なし・境界値・既存データ（移行前の行）・フラグ OFF の経路を辿り、テストか実行で確かめる。DB の変更は、マイグレーションの順序と既存の行への影響を確かめる。",
        ),
        item(
            "release",
            "リリース順序と切り戻しを説明できる",
            "API・DB・設定・本番の挙動のどれかが変わる PR で確かめる。どれも変わらなければ（文書・テストだけの変更など）、その根拠を書いて ok。\n\
             旧クライアント・既存データへの影響、リリース順序（API とクライアントのどちらが先か）、切り戻し方法が PR 説明に書かれ、実態と合う。互換性を壊しうる変更や、リリース時期を制御したい機能は feature flag で切り替えられる。",
        ),
        item(
            "tests_ci",
            "テストと CI",
            "gh pr checks が全て通っている（skip を除く）。追加・変更したコードがテストで押さえられ、テストの期待値が実装と同じ式で導出されていない。",
        ),
        item(
            "reviews",
            "未解決のレビュー指摘が無い",
            "gh pr view のコメントに加え、gh api repos/<owner>/<repo>/pulls/<番号>/comments と reviews を全て見る。AI レビュー・セキュリティレビューを含め、対応も却下理由の返信も無い指摘があれば ng。",
        ),
        item(
            "repo_rules",
            "リポジトリ固有の確認",
            "利用者の CLAUDE.md とそこで案内されている文書、リポジトリの CLAUDE.md・.claude/rules にある「PR を出す前」「マージ前」の確認項目を全て通す。通した項目と結果を書く。",
        ),
    ]
}

/// 項目の ID・名前・重複を確かめて前後の空白を落とす。label はエラーに出す項目の呼び名
pub fn validate_items(items: Vec<ChecklistItem>, label: &str) -> Result<Vec<ChecklistItem>> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for mut it in items {
        it.id = it.id.trim().to_string();
        it.title = it.title.trim().to_string();
        it.how = it.how.trim().to_string();
        it.repos = it.repos.iter().map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).collect();
        if it.id.is_empty() || !it.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            bail!("{label}の ID は英数字と - _ で入力してください（「{}」）", it.id);
        }
        if it.title.is_empty() {
            bail!("{label} {} に項目名がありません", it.id);
        }
        if !seen.insert(it.id.clone()) {
            bail!("{label}の ID {} が重複しています", it.id);
        }
        out.push(it);
    }
    Ok(out)
}

/// この PR に当てはまる項目（repo は owner/name、name はリポジトリ名）
pub fn applicable<'a>(items: &'a [ChecklistItem], repo: &str, name: &str) -> Vec<&'a ChecklistItem> {
    items.iter().filter(|i| i.enabled && (i.repos.is_empty() || i.repos.iter().any(|r| r == repo || r == name))).collect()
}

/// 確認役が出した1項目
#[derive(Debug, Clone, serde::Deserialize)]
pub struct Submitted {
    pub id: String,
    pub status: CheckStatus,
    #[serde(default)]
    pub checked: String,
    #[serde(default)]
    pub evidence: String,
    #[serde(default)]
    pub fix: String,
}

/// 提出をチェックリストと突き合わせる。全項目がそろい、確かめたことと根拠が書かれていなければ受け取らない
pub fn accept(items: &[&ChecklistItem], submitted: Vec<Submitted>) -> Result<Vec<CheckResult>> {
    let (out, problems) = examine(items, submitted);
    if !problems.is_empty() {
        bail!("受け取れません。直して出し直してください:\n- {}", problems.join("\n- "));
    }
    Ok(out)
}

/// 提出をチェックリストと突き合わせ、項目に当てはまり書き方も足りている結果と、受け取れない理由を返す。
/// 受け取れない提出でも、書けている項目の結果は画面に出せるよう分けて返す（問題が無い時は全項目がそろう）
pub fn examine(items: &[&ChecklistItem], submitted: Vec<Submitted>) -> (Vec<CheckResult>, Vec<String>) {
    let mut problems = Vec::new();
    let mut by_id = std::collections::HashMap::new();
    for s in submitted {
        if !items.iter().any(|i| i.id == s.id) {
            problems.push(format!("チェックリストに無い項目 {}", s.id));
        } else if by_id.insert(s.id.clone(), s).is_some() {
            problems.push("同じ項目が2回あります".to_string());
        }
    }
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        let Some(s) = by_id.remove(&it.id) else {
            problems.push(format!("{}（{}）の結果がありません", it.id, it.title));
            continue;
        };
        let before = problems.len();
        if s.checked.trim().is_empty() || s.evidence.trim().is_empty() {
            problems.push(format!("{} に checked（何をどう確かめたか）と evidence（結果・根拠）の両方を書いてください", it.id));
        }
        if s.status == CheckStatus::Ng && s.fix.trim().is_empty() {
            problems.push(format!("{} は ng なので fix（どのファイルの何をどう直すか）を書いてください", it.id));
        }
        if s.status == CheckStatus::Human && s.fix.trim().is_empty() {
            problems.push(format!(
                "{} は human なので fix に、人が何をどこで確かめる・決めるか、どうなれば良いか、なぜ自分では確かめられないかを書いてください",
                it.id
            ));
        }
        if problems.len() > before {
            continue;
        }
        out.push(CheckResult {
            id: it.id.clone(),
            title: it.title.clone(),
            status: s.status,
            checked: s.checked.trim().into(),
            evidence: s.evidence.trim().into(),
            fix: s.fix.trim().into(),
        });
    }
    (out, problems)
}

pub fn is_mergeable(items: &[CheckResult]) -> bool {
    items.iter().all(|i| i.status != CheckStatus::Ng)
}

fn short(head: &str) -> &str {
    &head[..head.len().min(7)]
}

/// human の項目で人にしてほしいこと。fix に書かせる前の結果は根拠で代える
pub fn human_ask(i: &CheckResult) -> &str {
    if i.fix.trim().is_empty() { &i.evidence } else { &i.fix }
}

fn first_line(s: &str) -> &str {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("")
}

/// チケットの結果に書く文。1行目は gate.rs の verdict_of が読む「マージ可（head …）」「要修正（head …）」
pub fn result_text(head: &str, summary: &str, items: &[CheckResult]) -> String {
    let ok = is_mergeable(items);
    let mut s = format!("{}（head {}）。{}\n", if ok { crate::gate::VERDICT_OK } else { crate::gate::VERDICT_FIX }, short(head), summary.trim());
    for i in items {
        let line = match i.status {
            CheckStatus::Ng => format!("❌ {}: {}", i.title, first_line(&i.fix)),
            CheckStatus::Human => format!("懸念（人が確認）: {}: {}", i.title, first_line(human_ask(i))),
            CheckStatus::Ok => format!("✅ {}: {}", i.title, first_line(&i.evidence)),
        };
        s.push_str(&line);
        s.push('\n');
    }
    s.trim_end().to_string()
}

/// 修正役に渡す指摘（ng の項目を、確認役が見たことと根拠つきで）
pub fn findings_for_fixer(check: &PrCheck, all_titles: &[String]) -> String {
    let mut s = String::new();
    for i in check.items.iter().filter(|i| i.status == CheckStatus::Ng) {
        s.push_str(&format!("### ❌ {}（{}）\n- 直すこと: {}\n- 確認役が調べたこと: {}\n- 分かったこと: {}\n\n", i.title, i.id, i.fix, i.checked, i.evidence));
    }
    let human: Vec<_> = check.items.iter().filter(|i| i.status == CheckStatus::Human).collect();
    if !human.is_empty() {
        s.push_str("### 人に頼むこと（あなたは直さなくて構いません。PR 説明の「## 確認」に、人の確認を待っていると書いてください）\n");
        for i in human {
            s.push_str(&format!("- {}: {}\n", i.title, first_line(human_ask(i))));
        }
        s.push('\n');
    }
    s.push_str(&format!("### 直した後に確認役が調べる項目\n{}\n", all_titles.join(" / ")));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(id: &str, status: CheckStatus) -> Submitted {
        Submitted { id: id.into(), status, checked: "rg ListItems ~/project/web".into(), evidence: "呼び出し2箇所、どちらも影響なし".into(), fix: "直す".into() }
    }

    #[test]
    fn defaults_are_valid_and_cover_the_whole_system_and_the_evidence() {
        let items = validate_items(default_items(), "レビュー項目").unwrap();
        let ids: Vec<_> = items.iter().map(|i| i.id.as_str()).collect();
        for want in ["outcome", "system", "release", "tests_ci", "reviews", "repo_rules"] {
            assert!(ids.contains(&want), "{want} が無い");
        }
    }

    #[test]
    fn validate_rejects_bad_ids_and_duplicates() {
        let mut dup = default_items();
        dup.push(dup[0].clone());
        assert!(validate_items(dup, "レビュー項目").unwrap_err().to_string().contains("重複"));
        let mut bad = default_items();
        bad[0].id = "アウトカム".into();
        assert!(validate_items(bad, "レビュー項目").is_err());
    }

    #[test]
    fn items_can_be_limited_to_some_repos() {
        let mut items = default_items();
        items[0].repos = vec!["mobile-app".into()];
        items[1].enabled = false;
        let ids = |repo, name| applicable(&items, repo, name).iter().map(|i| i.id.clone()).collect::<Vec<_>>();
        assert!(!ids("o/api", "api").contains(&"outcome".to_string()));
        assert!(ids("o/mobile-app", "mobile-app").contains(&"outcome".to_string()));
        assert!(!ids("o/mobile-app", "mobile-app").contains(&"system".to_string()), "無効な項目は使わない");
    }

    #[test]
    fn a_submission_must_cover_every_item_with_what_was_checked_and_evidence() {
        let items = default_items();
        let items: Vec<_> = items.iter().take(3).collect();
        let err = accept(&items, vec![sub("outcome", CheckStatus::Ok)]).unwrap_err().to_string();
        assert!(err.contains("system") && err.contains("edge"), "{err}");

        let mut vague = sub("system", CheckStatus::Ok);
        vague.checked = " ".into();
        let mut no_fix = sub("edge", CheckStatus::Ng);
        no_fix.fix = String::new();
        let mut no_ask = sub("outcome", CheckStatus::Human);
        no_ask.fix = String::new();
        let err = accept(&items, vec![no_ask, vague, no_fix, sub("extra", CheckStatus::Ok)]).unwrap_err().to_string();
        for want in ["system に checked", "edge は ng", "outcome は human", "チェックリストに無い項目 extra"] {
            assert!(err.contains(want), "{want} が無い: {err}");
        }

        let ok = accept(&items, vec![sub("edge", CheckStatus::Ok), sub("outcome", CheckStatus::Ok), sub("system", CheckStatus::Human)]).unwrap();
        assert_eq!(ok.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["outcome", "system", "edge"], "チェックリストの順");
        assert_eq!(ok[0].title, "アウトカムを満たす");
    }

    fn check(items: Vec<CheckResult>) -> PrCheck {
        PrCheck { id: 1, task_id: 2, pr_url: "u".into(), head: "abcdef0123".into(), summary: "API と web を確認".into(), items, created_at: String::new() }
    }

    fn res(id: &str, status: CheckStatus) -> CheckResult {
        CheckResult { id: id.into(), title: format!("{id} の項目"), status, checked: "見た".into(), evidence: "根拠".into(), fix: "直す".into() }
    }

    #[test]
    fn belph_decides_the_verdict_from_the_items() {
        let ok = vec![res("a", CheckStatus::Ok), res("b", CheckStatus::Human)];
        let text = result_text("abcdef0123", "まとめ", &ok);
        assert!(text.starts_with("マージ可（head abcdef0）。まとめ"), "{text}");
        assert!(text.contains("懸念（人が確認）: b の項目"));

        let ng = vec![res("a", CheckStatus::Ok), res("b", CheckStatus::Ng)];
        let text = result_text("abcdef0123", "まとめ", &ng);
        assert!(text.starts_with("要修正（head abcdef0）"), "{text}");
        assert!(text.contains("❌ b の項目: 直す"));
    }

    #[test]
    fn the_fixer_gets_every_item_with_evidence() {
        let c = check(vec![res("a", CheckStatus::Ok), res("b", CheckStatus::Ng), res("c", CheckStatus::Human)]);
        let f = findings_for_fixer(&c, &["a の項目".into(), "b の項目".into()]);
        assert!(f.contains("❌ b の項目（b）") && f.contains("確認役が調べたこと: 見た"), "{f}");
        assert!(!f.contains("❌ a の項目"), "ok の項目は指摘しない");
        assert!(f.contains("人に頼むこと") && f.contains("「## 確認」"));
    }
}
