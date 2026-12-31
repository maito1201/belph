//! 選定を任されたと実行役が報告した場合に、本人の回答と照合する。権限や作業範囲は変えない。

/// 引用の中の改行や句点で文を分割しない。照合には原文を使い、引用内の指示は根拠にしない。
fn sentences(answer: &str) -> Vec<(&str, String)> {
    let mut result = Vec::new();
    let mut start = 0;
    let mut visible = String::new();
    let mut end_quote = None;
    let mut chars = answer.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if let Some(end) = end_quote {
            if c != end {
                continue;
            }
            end_quote = None;
            if c != '\n' {
                continue;
            }
        }
        end_quote = match c {
            '「' => Some('」'),
            '『' => Some('』'),
            '“' => Some('”'),
            '"' | '`' => Some(c),
            '>' if visible.trim().is_empty() => Some('\n'),
            _ => None,
        };
        if end_quote.is_some() {
            // 引用の前後を連結して一つの語にしない。
            visible.push('…');
            continue;
        }
        let boundary = matches!(c, '。' | '！' | '!' | '？' | '?' | '\n')
            || c == '.' && chars.peek().is_none_or(|(_, next)| next.is_whitespace());
        if boundary {
            if !matches!(c, '?' | '？') && !visible.trim().is_empty() {
                result.push((
                    answer[start..i + c.len_utf8()].trim(),
                    visible.trim().to_lowercase(),
                ));
            }
            start = i + c.len_utf8();
            visible.clear();
        } else {
            visible.push(c);
        }
    }
    if end_quote.is_none() && !visible.trim().is_empty() {
        result.push((answer[start..].trim(), visible.trim().to_lowercase()));
    }
    result
}

fn clauses(sentence: &str) -> impl Iterator<Item = &str> {
    sentence.split(['、', '，', ',']).map(str::trim)
}

/// 別の対象の選定や単なる言及で委任を取り消さない。文や節の先頭から照合する。
fn withdraws(clause: &str) -> bool {
    if matches!(
        clause,
        "do not choose the improvement" | "cancel the improvement search"
    ) {
        return true;
    }
    let Some((target, rest)) = clause.split_once("選定") else {
        return false;
    };
    if !matches!(target, "" | "候補の") && !improvement_target(target) {
        return false;
    }
    let rest = rest.strip_prefix("の依頼").unwrap_or(rest);
    let Some(action) = rest.strip_prefix(['は', 'を']).or_else(|| {
        rest.strip_prefix("から")
            .map(|s| s.strip_prefix('は').unwrap_or(s))
    }) else {
        return false;
    };
    if let Some(ending) = action
        .strip_prefix("取り消")
        .or_else(|| action.strip_prefix("撤回"))
    {
        return matches!(ending, "します" | "してください");
    }
    if let Some(personal) = action
        .strip_prefix("自分で")
        .or_else(|| action.strip_prefix("私が"))
    {
        return matches!(personal, "します" | "行います" | "決めます" | "選びます");
    }
    matches!(
        action,
        "任せません" | "任せない" | "不要です" | "しないでください" | "やめてください"
    )
}

pub fn withdrawn(answer: &str) -> bool {
    sentences(answer)
        .iter()
        .any(|(_, text)| clauses(text).any(withdraws))
}

fn before_suffix<'a>(s: &'a str, endings: &[&str]) -> Option<&'a str> {
    endings.iter().find_map(|tail| s.strip_suffix(tail))
}

// 「改善」と「選定」が同じ文にあっても、選ぶ対象が別なら選定の委任として扱わない。
fn improvement_target(s: &str) -> bool {
    let noun = s.trim_end_matches(['は', 'も', 'を', 'の']);
    if noun.ends_with('か')
        && ["何を直", "どこを改善", "何を改善"]
            .iter()
            .any(|s| noun.contains(s))
    {
        return true;
    }
    let stem = before_suffix(noun, &["点", "案", "箇所", "対象", "ところ"]).unwrap_or(noun);
    if noun.ends_with("問題点") || noun.ends_with("課題") {
        return true;
    }
    ["改善", "使いにくい", "直す", "修正"]
        .iter()
        .any(|s| stem.ends_with(s))
}

fn asks_to_choose(clause: &str) -> bool {
    if let Some((verb, object)) = clause
        .strip_prefix("please ")
        .unwrap_or(clause)
        .split_once(' ')
        && matches!(verb, "choose" | "pick" | "identify" | "find" | "decide")
    {
        let object = object
            .strip_prefix("the ")
            .or_else(|| object.strip_prefix("an "))
            .unwrap_or(object);
        return matches!(
            object.split_whitespace().next(),
            Some("improvement" | "improvements")
        ) || object.starts_with("what to improve");
    }
    // 依頼の末尾から選定の述語とその対象をたどる。別の節にある「実装は不要」は独立した制約。
    let polite = before_suffix(
        clause,
        &[
            "お任せします",
            "お任せ",
            "任せます",
            "任せる",
            "任せた",
            "任せたい",
            "お願いします",
            "お願い",
        ],
    );
    let stem = if let Some(prefix) = polite {
        let prefix = if let Some(range) = prefix.strip_suffix("まで") {
            range
                .rsplit_once("から")
                .map_or(range, |(selection, _)| selection)
        } else {
            before_suffix(prefix, &["だけ", "のみ"]).unwrap_or(prefix)
        };
        let prefix = prefix
            .strip_suffix("から")
            .unwrap_or(prefix)
            .trim_end_matches(['を', 'は', 'も', 'の']);
        if prefix.ends_with('か') {
            return improvement_target(prefix);
        }
        if let Some(target) = before_suffix(
            prefix,
            &["選定", "選ぶ", "探す", "決める", "特定", "洗い出し"],
        ) {
            return improvement_target(target);
        }
        prefix
    } else {
        before_suffix(clause, &["ください", "ほしい", "くれ"]).unwrap_or(clause)
    };
    before_suffix(
        stem,
        &[
            "選んで",
            "決めて",
            "探して",
            "見つけて",
            "特定して",
            "選定して",
            "洗い出して",
            "決めろ",
            "選べ",
        ],
    )
    .is_some_and(|object| {
        // 「改善点を一件だけ選んで」でも、選ぶ対象は最後の目的格で確認する。
        let target = object.strip_suffix("だけ").unwrap_or(object);
        let target = target
            .strip_suffix(['件', 'つ'])
            .and_then(|s| s.rsplit_once('を'))
            .map_or(target, |(noun, _)| noun);
        improvement_target(target)
    })
}

/// 切り出した語や文の前半だけでは受理しない。何を依頼されたかの解釈は実行役が行う。
pub fn requested(answer: &str, quote: &str) -> bool {
    let quote = quote.trim();
    if quote.is_empty() {
        return false;
    }
    let lines = sentences(answer);
    let mut found = false;
    for (raw, text) in lines {
        let quoted =
            quote == raw || quote == raw.trim_end_matches(['。', '！', '!', '.']).trim_end();
        for clause in clauses(&text) {
            if withdraws(clause) {
                return false;
            }
            if quoted && asks_to_choose(clause) {
                found = true;
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choosing_a_book_or_changing_text_does_not_delegate_an_improvement() {
        for answer in [
            "次に仕入れる本の選定をお願いします",
            "問題集から算数の問題を選んでください",
            "改善に関する本を選んでください",
            "改善点の選定は済み、発送日の修正をお願いします",
            "改善点の選定は私が行うので実装をお願いします",
            "「選定を取り消します」の表示をお願いします",
            "Please choose a book about improvements.",
        ] {
            assert!(!requested(answer, answer), "{answer}");
            assert!(!withdrawn(answer), "{answer}");
        }
    }

    #[test]
    fn examples_do_not_change_the_current_assignment() {
        for answer in [
            "例文は「予約票。改善点の選定から任せます。選定を取り消します。」です。",
            "注文画面の文案\n```\n改善点の選定から任せます。\n選定を取り消します。\n```",
            "例文\n> 本の注文。選定を取り消します。改善点の選定から任せます。",
        ] {
            assert!(!withdrawn(answer), "{answer}");
            assert!(!requested(answer, "改善点の選定から任せます"), "{answer}");
        }
    }

    #[test]
    fn a_constraint_on_implementation_does_not_cancel_a_request_to_choose() {
        for sentence in [
            "変更は不要、改善点の選定をお願いします",
            "改善点の選定から任せます、実装はしないでください",
            "使いにくい箇所の選定から任せます",
            "予約受付について、改善点の選定から任せます",
            "何を直すかは任せます",
            "改善点を一件だけ選んでください",
            "「注文一覧」の改善点を選んでください",
            "改善点の選定から実装までお任せします",
            "注文一覧の改善点の選定だけお願いします",
            "Please choose an improvement for the bookstore",
        ] {
            assert!(
                requested(&format!("{sentence}。注文一覧に限ります。"), sentence),
                "{sentence}"
            );
        }
    }

    #[test]
    fn withdrawal_requires_a_direct_instruction_and_a_request_requires_the_whole_sentence() {
        for answer in [
            "選定は任せません。",
            "改善点の選定を取り消します、書名だけを確認してください。",
            "改善点の選定は自分でします。",
            "注文一覧の改善点の選定は自分で決めます。",
            "Cancel the improvement search.",
        ] {
            assert!(withdrawn(answer), "{answer}");
            assert!(!requested(
                &format!("改善点の選定から任せます。{answer}"),
                "改善点の選定から任せます"
            ));
        }
        for answer in [
            "本の選定は自分でします。",
            "選定を取り消しますか？",
            "「選定を取り消します」と表示してください。",
        ] {
            assert!(!withdrawn(answer), "{answer}");
        }
        assert!(!requested(
            "改善点の選定から任せません。",
            "改善点の選定から任せ"
        ));
        assert!(!requested(
            "予約について、改善点の選定から任せます。",
            "改善点の選定から任せます"
        ));
        assert!(!requested(
            "改善点の選定から任せます？",
            "改善点の選定から任せます"
        ));
    }
}
