//! オートメーションの図: Automaton Engine が何をきっかけに何をするか。汎用の部品（ノード）と、それをつなぐ線。
//! 保存された図（store の workflow）をエンジン（automaton.rs）が読んで動く。保存が無ければ既定の図（default_workflow）。
//!
//! 働く部品は8種類だけ。何を見るか・何を条件にするか・AI に何をさせるか・チケットをどうするかは、部品の設定で差し替える。
//! 階層はファンクションで作る: ファンクションは中にノードの図を持ち、中の「入口」「出口」がそのファンクションの入口・出口になる（入れ子にできる）。
//! 既定の図の最上位は「5分ごと → 収集 → 整理 → 遂行」。エンジンは階層を知らず、平らに展開した図（Workflow::flatten）をたどる。
//! 線を流れるのは「項目」（合図・チケット・GitHub の変化）。項目の種類がノードの入口と合わないつなぎ方・輪になるつなぎ方は保存させない（validate）。
//! 開発のチケットの進め方も PR レビュー（レビュー・修正・やり直し）も、この部品の組み合わせで決める。
//! 二重起動の防止・同時実行数・自動実行のスイッチは
//! 図に出さず、エンジンが常に守る

use crate::models::PhaseRule;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// きっかけ: 決めた間隔で
    Schedule,
    /// きっかけ: 出来事が起きた時
    Event,
    /// データ: チケットを探す
    FindTasks,
    /// データ: GitHub の変化
    GithubChanges,
    /// 条件
    Filter,
    /// AI エージェント: プロンプトを実行する
    Agent,
    /// チケットを操作する（AI を使わない）
    TaskAction,
    /// 条件: 来た回数を数え、決めた回数に達したら流す（0に戻す入口あり）
    Counter,
    /// 条件: 流れてきたチケットを、遂行の条件を満たすまで順番待ちにする（後ろの実行役が、満たした時に作業する）
    Gate,
    /// 条件: 流れてきたチケットを、設定した開発の段階の並びに沿って進める（段階の決まりで作業させ、受け入れ要件を満たしたら次へ）
    Stages,
    /// 階層: 中にノードの図を持つ。中の入口・出口が、このノードの入口・出口になる
    Function,
    /// 階層: ファンクションの入口（外から来た線が、ここから中へ流れる）
    FnInput,
    /// 階層: ファンクションの出口（ここに来た線が、外へ流れる）
    FnOutput,
}

impl NodeKind {
    /// 階層を作るだけで、自分では働かない部品。平らに展開すると消える
    pub fn is_structure(self) -> bool {
        matches!(self, NodeKind::Function | NodeKind::FnInput | NodeKind::FnOutput)
    }
}

pub const ALL_KINDS: [NodeKind; 13] = [
    NodeKind::Schedule,
    NodeKind::Event,
    NodeKind::FindTasks,
    NodeKind::GithubChanges,
    NodeKind::Filter,
    NodeKind::Counter,
    NodeKind::Gate,
    NodeKind::Stages,
    NodeKind::Agent,
    NodeKind::TaskAction,
    NodeKind::Function,
    NodeKind::FnInput,
    NodeKind::FnOutput,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Trigger,
    Data,
    Condition,
    Ai,
    Action,
    Structure,
}

/// 線を流れる項目の種類
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flow {
    /// 合図（中身の無い項目1つ）
    Tick,
    /// チケット
    Tasks,
    /// GitHub の変化（1行1件）
    Changes,
}

impl Flow {
    pub fn label(self) -> &'static str {
        match self {
            Flow::Tick => "合図",
            Flow::Tasks => "チケット",
            Flow::Changes => "GitHub の変化",
        }
    }
}

/// 入口で受け取れるもの
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Input {
    /// きっかけは受け取らない
    None,
    Any,
    /// チケットか GitHub の変化（合図は受け取らない）
    Items,
}

/// 出口から出る項目の種類
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", content = "flow", rename_all = "snake_case")]
pub enum Out {
    Fixed(Flow),
    /// 入口に来たものをそのまま（条件）
    Same,
    /// 出来事の種類で決まる
    ByEvent,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub out: Out,
}

/// 入口。ほとんどの部品は入口1つ（in）。数える部品は「数える」と「0に戻す」の2つ
#[derive(Debug, Clone, Serialize)]
pub struct InPortSpec {
    pub id: &'static str,
    pub label: &'static str,
}

pub type Options = Vec<(&'static str, &'static str)>;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FieldKind {
    Number { min: f64, max: f64, default: f64, unit: &'static str },
    Bool { default: bool },
    /// 1つ選ぶ。options は (値, 表示)
    Select { options: Options, default: &'static str },
    /// 複数選ぶ
    Choices { options: Options, default: Vec<&'static str> },
    /// 文。multiline は複数行（プロンプトなど）
    Text { default: String, multiline: bool },
    /// 条件のルールの並び（項目・比べ方・値）
    Rules,
}

/// 設定を画面に出す条件: key の値が values のどれかの時だけ
#[derive(Debug, Clone, Serialize)]
pub struct When {
    pub key: &'static str,
    pub values: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    /// 補足（差し込める値の一覧など）
    #[serde(skip_serializing_if = "str::is_empty")]
    pub note: &'static str,
}

/// ノードの種類ごとの決まり（画面にもこのまま渡す）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KindSpec {
    pub kind: NodeKind,
    pub category: Category,
    pub label: &'static str,
    pub summary: &'static str,
    pub input: Input,
    /// 入口の並び（きっかけは空）
    pub inputs: Vec<InPortSpec>,
    pub ports: Vec<PortSpec>,
    pub fields: Vec<FieldSpec>,
}

// ---- 項目の中身（条件で使う） ----

/// 項目の値の型
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ValueType {
    Number { unit: &'static str },
    Bool,
    Text,
    /// options は (値, 表示)。開発の段階は設定から作るので、持ち主のある文字列にする
    Select { options: Vec<(String, String)> },
}

/// 条件で選べる項目。flow が None なら、どの項目でも使える全体の値
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemField {
    pub key: &'static str,
    pub label: &'static str,
    pub flow: Option<Flow>,
    pub value: ValueType,
    /// この出来事から来たチケットにだけある（エラー文・レビューの結論など）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<&'static str>,
}

pub const STATUSES: [(&str, &str); 5] = [("todo", "新着"), ("running", "実行中"), ("needs_you", "要対応"), ("blocked", "ブロック"), ("done", "完了")];
pub const EXECUTORS: [(&str, &str); 3] = [("background", "AI（バックグラウンド）"), ("desktop", "Claude Desktop"), ("human", "人")];
/// GitHub の変化の種類（変化1件ごとに1つ）
pub const CHANGE_KINDS: [(&str, &str); 14] = [
    ("pr_new_head", "自分の PR に新しい push があった（PR を出した時を含む）"),
    ("ci_failed", "PR の CI が落ちた"),
    ("ci_passed", "PR の CI が通った"),
    ("conflict", "PR がコンフリクトした"),
    ("mergeable", "PR のコンフリクトが解けた"),
    ("changes_requested", "PR に修正を求めるレビューが付いた"),
    ("approved", "PR が承認された"),
    ("review_other", "PR のレビューの状態が変わった（その他）"),
    ("pr_comment", "PR に他人がコメントした"),
    ("pr_closed", "PR がマージかクローズされた"),
    ("assigned", "Issue が自分に割り当てられた"),
    ("unassigned", "Issue の割り当てが外れたかクローズされた"),
    ("issue_state", "チケットの Issue が開いた・閉じた"),
    ("issue_comment", "チケットの Issue に他人がコメントした"),
];

pub const SETTLED_KINDS: [(&str, &str); 3] = [("needs_you", "要対応になった"), ("blocked", "ブロックになった"), ("error", "AI の作業がエラーで止まり、やり直さなかった")];

/// 工程の無いチケットの phase の値（段階の id には使えない）
pub const NO_PHASE: (&str, &str) = ("none", "段階なし");
pub const VERDICTS: [(&str, &str); 3] = [("ok", "マージしてよい"), ("fix", "直す項目がある"), ("none", "項目の結果を出さずに終わった")];

/// チケットの項目（flow がチケット）は、GitHub の変化にも使える（その変化を扱うチケットの値。扱うチケットが無ければ値が無い）
/// stages は設定の開発の段階（phase で選べる値になる）
pub fn item_fields(stages: &[PhaseRule]) -> Vec<ItemField> {
    use Flow::*;
    let select = |options: &[(&str, &str)]| ValueType::Select { options: options.iter().map(|(v, l)| (v.to_string(), l.to_string())).collect() };
    let phases = ValueType::Select {
        options: std::iter::once((NO_PHASE.0.to_string(), NO_PHASE.1.to_string())).chain(stages.iter().map(|r| (r.phase.as_str().to_string(), r.label.clone()))).collect(),
    };
    let f = |key, label, flow, value| ItemField { key, label, flow, value, event: None };
    let ev = |event, key, label, value| ItemField { key, label, flow: Some(Tasks), value, event: Some(event) };
    let n = |unit| ValueType::Number { unit };
    vec![
        f("status", "状態", Some(Tasks), select(&STATUSES)),
        f("executor", "担当", Some(Tasks), select(&EXECUTORS)),
        f("phase", "今の段階", Some(Tasks), phases),
        f("planned", "踏む段階が決まっている（段階を踏まないと決めたチケットも含む）", Some(Tasks), ValueType::Bool),
        f("title", "タイトル", Some(Tasks), ValueType::Text),
        f("running", "AI が今このチケットの作業をしている", Some(Tasks), ValueType::Bool),
        f("ai_waiting", "新着で担当が AI（実行役が着手する）", Some(Tasks), ValueType::Bool),
        f("queued", "実行役に動かすと決まり、空き枠を待っている", Some(Tasks), ValueType::Bool),
        f("pr_review", "PR レビューの仕組みが作ったチケット（レビュー・修正）", Some(Tasks), ValueType::Bool),
        f("paused", "人が停止させた", Some(Tasks), ValueType::Bool),
        f("watching", "PR・Issue がマージ・クローズ・CI 成功になるのを待っている（まだ起きていない）", Some(Tasks), ValueType::Bool),
        f("watch_reviews", "進展がないまま監視結果を再判断させた回数", Some(Tasks), n("回")),
        f("watch_failed", "PR が未マージで閉じた、CI の成功待ちで失敗した、または監視先を3回続けて取得できなかった", Some(Tasks), ValueType::Bool),
        f("watch_met", "チケットで待つと決めたこと（PR のマージ・Issue のクローズ・CI の成功のどれか）が起きた", Some(Tasks), ValueType::Bool),
        f("waiting_for", "待っている PR・Issue とその状態", Some(Tasks), ValueType::Text),
        f("handed_off", "人に回したあと、人の書き込みも段階の進みもない", Some(Tasks), ValueType::Bool),
        f("given_to_ai", "人の書き込みや段階の進みがないまま、もう AI エージェントに渡した", Some(Tasks), ValueType::Bool),
        f("pushes", "人の書き込みや段階の進みがないまま、AI が再開させた回数", Some(Tasks), n("回")),
        f("retries", "人の書き込みや段階の進みがないまま、エラーでやり直した回数", Some(Tasks), n("回")),
        f("idle_min", "最後に更新されてからの時間", Some(Tasks), n("分")),
        ev("run_error", "error", "エラー文", ValueType::Text),
        ev("run_error", "transient", "混雑・通信・時間切れによる一時的なエラー", ValueType::Bool),
        ev("review_done", "verdict", "レビューの結論", select(&VERDICTS)),
        ev("review_done", "human_left", "人にしか確かめられない項目が残っている", ValueType::Bool),
        ev("review_done", "new_push", "レビューを始めた後に新しい push があった", ValueType::Bool),
        ev("review_done", "rounds", "マージしてよいと出るまでに直させた回数", n("回")),
        ev("review_done", "ng_items", "直す項目", ValueType::Text),
        ev("review_done", "human_items", "人が確かめる項目", ValueType::Text),
        ev("fix_done", "fix_result", "修正のチケットの終わり方", select(&[("done", "完了"), ("dropped", "取り下げ・削除")])),
        ev("fix_done", "fix_task", "修正のチケットの番号", n("")),
        f("change", "変化の種類", Some(Changes), select(&CHANGE_KINDS)),
        f("has_task", "この PR・Issue を扱うチケットがある（PR レビューのチケットを除く）", Some(Changes), ValueType::Bool),
        f("text", "変化の内容", Some(Changes), ValueType::Text),
        f("rate", "Claude の5時間枠の使用率", None, n("%")),
        f("free_slots", "同時に動かせる AI の残り枠", None, n("件")),
    ]
}

/// 項目の決まり。phase で選べる段階は設定が持つので、ここでは入らない（段階の id は、段階を保存する時に確かめる）
pub fn item_field(key: &str) -> Option<ItemField> {
    item_fields(&[]).into_iter().find(|f| f.key == key)
}

/// 比べ方: (値, 表示, 使える型)
pub const OPS: [(&str, &str, &str); 11] = [
    ("lt", "より小さい", "number"),
    ("le", "以下", "number"),
    ("gt", "より大きい", "number"),
    ("ge", "以上", "number"),
    ("eq", "と等しい", "number"),
    ("is_true", "である", "bool"),
    ("is_false", "でない", "bool"),
    ("contains", "を含む", "text"),
    ("not_contains", "を含まない", "text"),
    ("in", "のどれか", "select"),
    ("not_in", "のどれでもない", "select"),
];

fn type_name(v: &ValueType) -> &'static str {
    match v {
        ValueType::Number { .. } => "number",
        ValueType::Bool => "bool",
        ValueType::Text => "text",
        ValueType::Select { .. } => "select",
    }
}

/// 条件のルール1つ
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub field: String,
    pub op: String,
    #[serde(default)]
    pub value: Value,
}

// ---- AI エージェントの道具 ----

pub const AGENT_TOOLS: [(&str, &str); 9] = [
    ("list_tasks", "チケットの一覧を見る"),
    ("get_task", "チケットの詳細・履歴・会話を読む"),
    ("create_task", "チケットを作る"),
    ("update_task", "チケットを更新する（状態・見張り・踏む段階の決め直しなど）"),
    ("plan_task", "踏む段階が未決定のチケットに、段階の並びを決める（計画役）"),
    ("push_task", "止まったチケットに次の一手を渡して再開させる"),
    ("hand_off_task", "チケットを人に回す"),
    ("get_profile", "利用者の業務（work_profile）を読む"),
    ("approve", "許可が要る操作を利用者に確かめる"),
];

pub const PROMPT_VARS: &str = "差し込める値: {{items}} 流れてきた項目 / {{notes}} きっかけの一言 / {{now}} 今の日時 / {{last_run}} 前回このエージェントが動いた時刻 / {{work_profile}} 利用者の業務 / {{default_cwd}} 既定の作業ディレクトリ / {{open_tasks}} 未完了のチケット";

// ---- 部品の決まり ----

fn port(id: &'static str, label: &'static str, out: Out) -> PortSpec {
    PortSpec { id, label, out }
}
fn field(key: &'static str, label: &'static str, kind: FieldKind) -> FieldSpec {
    FieldSpec { key, label, kind, when: None, note: "" }
}
fn num(key: &'static str, label: &'static str, min: f64, max: f64, default: f64, unit: &'static str) -> FieldSpec {
    field(key, label, FieldKind::Number { min, max, default, unit })
}
fn flag(key: &'static str, label: &'static str) -> FieldSpec {
    field(key, label, FieldKind::Bool { default: true })
}
fn text(key: &'static str, label: &'static str, multiline: bool) -> FieldSpec {
    field(key, label, FieldKind::Text { default: String::new(), multiline })
}
fn when(mut f: FieldSpec, key: &'static str, values: &[&'static str]) -> FieldSpec {
    f.when = Some(When { key, values: values.to_vec() });
    f
}
fn noted(mut f: FieldSpec, note: &'static str) -> FieldSpec {
    f.note = note;
    f
}

pub const EVENTS: [(&str, &str); 6] = [
    ("arrived", "チケットが新着になった"),
    ("settled", "チケットが要対応・ブロックになった"),
    ("run_error", "AI の作業がエラーで終わった"),
    ("requested", "チャットで収集を頼まれた"),
    ("review_done", "PR のレビューが終わった"),
    ("fix_done", "PR の修正が終わった"),
];

pub const ACTIONS: [(&str, &str); 7] = [
    ("instruct", "実行役への指示を決める（後ろの実行役が、この指示で作業する）"),
    ("retry", "やり直す時刻を決める（後ろの実行役はその時刻まで待つ）"),
    ("hand_off", "人に回す"),
    ("set_status", "状態を変える"),
    ("review", "PR の今の head をレビューさせる"),
    ("fix", "レビューの指摘を直させる"),
    ("close_review", "PR のレビューと修正のチケットを閉じる"),
];

/// 出来事が流す項目の種類
pub fn event_flow(event: &str) -> Flow {
    match event {
        "arrived" | "settled" | "run_error" | "review_done" | "fix_done" => Flow::Tasks,
        _ => Flow::Tick,
    }
}

pub fn event_label(event: &str) -> &'static str {
    EVENTS.iter().find(|(v, _)| *v == event).map_or("", |(_, l)| l)
}

const NOTE_NOTE: &str = "AI エージェントのプロンプトの {{notes}} に入る";
/// AI エージェントがチケットの会話で作業させる（実行役）。会話はチケットごと
pub const SESSION_TASK: &str = "task";
const WORKER_VARS: &str = "{{項目}} で流れてきた項目の値を差し込める（例: {{text}} GitHub の変化の内容、{{error}} エラー文、{{waiting_for}} 待っていたこと）。前の「チケットを操作」で指示が決まっていれば、そちらを使う。どちらも空なら、チケットの中身と工程の受け入れ要件から Belph が作る最初の指示（会話があれば続きを促す指示）で動かす";
const MESSAGE_VARS: &str = "{{項目}} で流れてきた項目の値を差し込める（例: {{text}} GitHub の変化の内容、{{ng_items}} レビューの直す項目、{{rounds}} 直させた回数）";

pub fn spec(kind: NodeKind) -> KindSpec {
    use Category::*;
    use NodeKind as K;
    let (category, label, summary, input, ports, fields) = match kind {
        K::Function => (
            Structure,
            "ファンクション",
            "ノードの集まりを1つのノードにまとめる。開くと中の図を編集できる。中に置いた「入口」「出口」が、このノードの入口・出口になる。中にファンクションを置いて階層にできる。無効にすると中のノードも全部止まる。",
            Input::Any,
            vec![],
            vec![],
        ),
        K::FnInput => (
            Structure,
            "入口",
            "ファンクションの入口。外でこのファンクションの入口につないだ線が、ここから中へ流れる。名前が外から見た入口の名前になる。",
            Input::None,
            vec![port("out", "中へ", Out::Same)],
            vec![],
        ),
        K::FnOutput => (
            Structure,
            "出口",
            "ファンクションの出口。ここにつないだ線が、外でこのファンクションの出口につないだ先へ流れる。名前が外から見た出口の名前になる。",
            Input::Any,
            vec![],
            vec![],
        ),
        K::Stages => (
            Condition,
            "開発の段階",
            "後ろの実行役が再開させるチケットに、そのチケットの今の段階と、まだ満たしていない受け入れ要件（保存してある結果から）を指示に添える。どの段階を踏むかは仕事ごとに決めてチケットが持つ（チケットを作る役・計画役・推進役・人が決める。実行役には変えられない）。受け入れ要件の全項目が ok の時だけ次の段階へ進める決まりは、このノードが無くても、段階を踏むチケットすべてに効く（実行役の報告を受け取る時に確かめる）。別の確認役が確かめる段階（PR のレビュー）は、ここではなく整理が始め、通ったら Belph が次の段階へ進める。段階を踏まないチケットは、そのまま通す。",
            Input::Items,
            vec![port("out", "残りの要件を添えて", Out::Same)],
            vec![],
        ),
        K::Gate => (
            Condition,
            "遂行の条件",
            "流れてきたチケットを、条件を満たすまで順番待ちにする。後ろにある実行役（チケットの会話で作業させる AI エージェント）は、条件を満たしたチケットから、ボードの並び順で作業する。使用率の上限は、実行役の値ではなくここの値を使う。同時に動かす数の空き・やり直すと決めた時刻・自動実行のスイッチは、ここに書かなくてもエンジンが必ず守る。無効にすると、後ろへは何も流れない。",
            Input::Items,
            vec![port("out", "満たしたら", Out::Same)],
            vec![
                num("rate_ceiling", "5時間枠の使用率がこれ以上なら待つ", 50.0, 100.0, 95.0, "%"),
                field("match", "ルールの合わせ方", FieldKind::Select { options: vec![("all", "すべて満たす"), ("any", "どれかを満たす")], default: "all" }),
                noted(field("rules", "ほかに待つ条件（満たすまで待つ）", FieldKind::Rules), "順番が来るたびに、その時のチケットの項目と全体の値で確かめる（出来事の中身や GitHub の変化の内容は使えない）"),
            ],
        ),
        K::Counter => (
            Condition,
            "数える",
            "「数える」に来た回数を数え、決めた回数に達したら合図を流して0に戻る。「0に戻す」に何か来たら数え直す。数えた回数は再起動しても残る。",
            Input::Any,
            vec![port("reached", "回数に達した", Out::Fixed(Flow::Tick))],
            vec![
                num("times", "回数", 1.0, 1000.0, 12.0, "回"),
                noted(text("note", "後ろに渡す一言", true), NOTE_NOTE),
            ],
        ),
        K::Schedule => (
            Trigger,
            "定期",
            "決めた間隔で合図を流す。",
            Input::None,
            vec![port("out", "合図", Out::Fixed(Flow::Tick))],
            vec![
                num("every", "間隔", 1.0, 86400.0, 5.0, ""),
                field("unit", "単位", FieldKind::Select { options: vec![("sec", "秒"), ("min", "分")], default: "min" }),
                noted(text("note", "後ろに渡す一言", true), NOTE_NOTE),
            ],
        ),
        K::Event => (
            Trigger,
            "出来事",
            "選んだ出来事が起きた時に流す。チケットの出来事はそのチケットを、それ以外は合図を流す。",
            Input::None,
            vec![port("out", "起きた", Out::ByEvent)],
            vec![
                field("event", "出来事", FieldKind::Select { options: EVENTS.to_vec(), default: "settled" }),
                when(
                    field(
                        "statuses",
                        "どうなった時",
                        FieldKind::Choices { options: SETTLED_KINDS.to_vec(), default: SETTLED_KINDS.iter().map(|(v, _)| *v).collect() },
                    ),
                    "event",
                    &["settled"],
                ),
                noted(text("note", "後ろに渡す一言", true), NOTE_NOTE),
            ],
        ),
        K::FindTasks => (
            Data,
            "チケットを探す",
            "選んだ状態のチケットを流す。後ろの条件で、チケットの中身（動きがない時間・再開させた回数など）で絞る。",
            Input::Any,
            vec![port("out", "チケット", Out::Fixed(Flow::Tasks))],
            vec![
                field("statuses", "状態", FieldKind::Choices { options: STATUSES[..4].to_vec(), default: vec!["needs_you", "blocked"] }),
                noted(field("refresh_watches", "チケットの監視先だけを GitHub で確認", FieldKind::Bool { default: false }),
                    "選んだ状態のうち、ブロック中で監視対象の PR・Issue があるチケットだけを確認して流す。対象がない時は通信しない。"),
                noted(text("note", "チケットに付ける一言", true), "AI エージェントに渡すチケットの why に入る（空ならきっかけの一言）"),
            ],
        ),
        K::GithubChanges => (
            Data,
            "GitHub の変化",
            "GitHub を1回見て（トークンは使わない）、前回からの変化を1件ずつ流す。変化が無ければ「変化がなかった」に合図を流す。CI の実行中など結果待ちの値は変化にしない。ブロックのチケットが待つ PR・Issue も同時に見る。",
            Input::Any,
            vec![port("out", "変化があった", Out::Fixed(Flow::Changes)), port("none", "変化がなかった", Out::Fixed(Flow::Tick))],
            vec![
                noted(text("note", "変化に付ける一言", true), "AI エージェントのプロンプトの {{notes}}・チケットの why に入る（空ならきっかけの一言）"),
                flag("pr_head", "自分の PR への push"),
                flag("pr_review", "自分の PR のレビュー"),
                flag("pr_ci", "自分の PR の CI"),
                flag("pr_mergeable", "自分の PR のコンフリクト"),
                flag("pr_comments", "自分の PR への他人のコメント"),
                flag("pr_closed", "自分の PR のマージ・クローズ"),
                flag("assigned", "自分に割り当てられた Issue の増減"),
                flag("issue_state", "チケットの Issue の open / closed"),
                flag("issue_comments", "チケットの Issue への他人のコメント"),
            ],
        ),
        K::Filter => (
            Condition,
            "条件",
            "流れてきた項目をルールで分ける。",
            Input::Any,
            vec![port("yes", "はい", Out::Same), port("no", "いいえ", Out::Same)],
            vec![
                field("match", "ルールの合わせ方", FieldKind::Select { options: vec![("all", "すべて満たす"), ("any", "どれかを満たす")], default: "all" }),
                field("rules", "ルール", FieldKind::Rules),
            ],
        ),
        K::Agent => (
            Ai,
            "AI エージェント",
            "プロンプトを実行する（トークンを使う）。新しい会話で判断させた時は、終わると、渡したチケットを今の中身で出口から流す（何を決めたかは後ろの条件で分ける）。新しい会話で判断させるか、流れてきたチケットの会話で作業させる（実行役）かを選ぶ。新しい会話は動いている間に流れてきた項目をためて次の回にまとめて渡す。チケットの会話はチケットごとに、同時に動かせる数の空きができ次第動かす。",
            Input::Any,
            vec![port("done", "判断を終えたチケット", Out::Fixed(Flow::Tasks))],
            vec![
                field(
                    "session",
                    "どの会話で動かすか",
                    FieldKind::Select {
                        options: vec![("new", "新しい会話で判断させる（Belph の道具だけを使う）"), (SESSION_TASK, "流れてきたチケットの会話で作業させる（実行役）")],
                        default: "new",
                    },
                ),
                when(text("system", "役割（システムプロンプト）", true), "session", &["new"]),
                when(noted(text("prompt", "指示", true), PROMPT_VARS), "session", &["new"]),
                when(noted(text("prompt", "実行役への指示", true), WORKER_VARS), "session", &[SESSION_TASK]),
                when(
                    field(
                        "tools",
                        "使える Belph の道具",
                        FieldKind::Choices { options: AGENT_TOOLS.to_vec(), default: vec!["list_tasks", "get_task", "create_task", "update_task", "approve"] },
                    ),
                    "session",
                    &["new"],
                ),
                noted(num("rate_ceiling", "5時間枠の使用率がこれ以上なら待つ", 50.0, 100.0, 95.0, "%"), "チケットの会話で作業させる実行役は、前に「遂行の条件」がある時は、そちらの値を使う"),
            ],
        ),
        K::TaskAction => (
            Action,
            "チケットを操作",
            "流れてきたチケットを、選んだ操作で動かす（AI は使わない）。GitHub の変化なら、その変化を扱うチケット（PR の操作はその PR）を動かす。動かしたチケットを後ろへ流す。",
            Input::Items,
            vec![port("done", "動かしたチケット", Out::Fixed(Flow::Tasks))],
            vec![
                field("op", "操作", FieldKind::Select { options: ACTIONS.to_vec(), default: "hand_off" }),
                when(noted(text("instructions", "実行役への指示", true), WORKER_VARS), "op", &["instruct"]),
                when(noted(text("message", "チケットに残す一言", true), MESSAGE_VARS), "op", &["hand_off", "set_status"]),
                when(num("backoff_min", "最初の待ち時間（回ごとに倍）", 1.0, 60.0, 2.0, "分"), "op", &["retry"]),
                when(
                    field(
                        "status",
                        "状態",
                        FieldKind::Select { options: vec![("todo", "新着"), ("needs_you", "要対応"), ("blocked", "ブロック"), ("done", "完了")], default: "needs_you" },
                    ),
                    "op",
                    &["set_status"],
                ),
            ],
        ),
    };
    let inputs = match (kind, input) {
        (_, Input::None) => vec![],
        // ファンクションの入口は、中に置いた「入口」で決まる
        (K::Function, _) => vec![],
        (K::Counter, _) => vec![InPortSpec { id: "in", label: "数える" }, InPortSpec { id: "reset", label: "0に戻す" }],
        _ => vec![InPortSpec { id: "in", label: "入口" }],
    };
    KindSpec { kind, category, label, summary, input, inputs, ports, fields }
}

/// 画面に渡す決まり一式
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub kinds: Vec<KindSpec>,
    pub fields: Vec<ItemField>,
    pub ops: Vec<(&'static str, &'static str, &'static str)>,
}

/// stages は設定の開発の段階（条件の「開発の工程」で選べる値になる）
pub fn catalog(stages: &[PhaseRule]) -> Catalog {
    Catalog { kinds: ALL_KINDS.iter().map(|k| spec(*k)).collect(), fields: item_fields(stages), ops: OPS.to_vec() }
}

// ---- 図 ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Node {
    pub id: String,
    pub kind: NodeKind,
    /// 画面に出す名前（空なら種類の名前）
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub config: Map<String, Value>,
    pub x: f64,
    pub y: f64,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// このノードが入っているファンクションの id（最上位は空）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent: String,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Edge {
    pub from: String,
    pub port: String,
    pub to: String,
    /// つなぐ先の入口（数える部品の「0に戻す」など。ほとんどは in）
    #[serde(default = "in_port")]
    pub to_port: String,
}

fn in_port() -> String {
    "in".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workflow {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

impl Node {
    fn field(&self, key: &str) -> Option<FieldKind> {
        spec(self.kind).fields.into_iter().find(|f| f.key == key).map(|f| f.kind)
    }

    /// 画面とエラーに出す名前
    /// 画面に出す名前。付けていなければ、出来事は選んだ出来事、それ以外は部品の名前
    pub fn name(&self) -> String {
        match self.title.trim() {
            "" if self.kind == NodeKind::Event => {
                let ev = self.select("event");
                EVENTS.iter().find(|(k, _)| *k == ev).map_or(ev.clone(), |(_, l)| l.to_string())
            }
            "" => spec(self.kind).label.to_string(),
            t => t.to_string(),
        }
    }

    pub fn num(&self, key: &str) -> f64 {
        match self.field(key) {
            Some(FieldKind::Number { default, .. }) => self.config.get(key).and_then(Value::as_f64).unwrap_or(default),
            _ => 0.0,
        }
    }

    pub fn flag(&self, key: &str) -> bool {
        match self.field(key) {
            Some(FieldKind::Bool { default }) => self.config.get(key).and_then(Value::as_bool).unwrap_or(default),
            _ => false,
        }
    }

    pub fn select(&self, key: &str) -> String {
        match self.field(key) {
            Some(FieldKind::Select { default, .. }) => self.config.get(key).and_then(Value::as_str).unwrap_or(default).to_string(),
            _ => String::new(),
        }
    }

    pub fn choices(&self, key: &str) -> Vec<String> {
        match self.field(key) {
            Some(FieldKind::Choices { default, .. }) => match self.config.get(key).and_then(Value::as_array) {
                Some(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
                None => default.iter().map(|s| s.to_string()).collect(),
            },
            _ => vec![],
        }
    }

    pub fn text(&self, key: &str) -> String {
        match self.field(key) {
            Some(FieldKind::Text { default, .. }) => self.config.get(key).and_then(Value::as_str).map(str::to_string).unwrap_or(default),
            _ => String::new(),
        }
    }

    pub fn rules(&self) -> Vec<Rule> {
        self.config.get("rules").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
    }

    /// 定期の間隔（秒）
    pub fn every_sec(&self) -> f64 {
        self.num("every") * if self.select("unit") == "sec" { 1.0 } else { 60.0 }
    }
}

impl Workflow {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// 有効な、出来事 event のきっかけ
    pub fn events<'a>(&'a self, event: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.nodes.iter().filter(move |n| n.enabled && n.kind == NodeKind::Event && n.select("event") == event)
    }

    /// ノードに出口 port があるか。ファンクションの出口は、中に置いた「出口」
    fn has_out(&self, n: &Node, port: &str) -> bool {
        match n.kind {
            NodeKind::Function => self.nodes.iter().any(|c| c.parent == n.id && c.kind == NodeKind::FnOutput && c.id == port),
            _ => spec(n.kind).ports.iter().any(|p| p.id == port),
        }
    }

    /// ノードに入口 port があるか。ファンクションの入口は、中に置いた「入口」
    fn has_in(&self, n: &Node, port: &str) -> bool {
        match n.kind {
            NodeKind::Function => self.nodes.iter().any(|c| c.parent == n.id && c.kind == NodeKind::FnInput && c.id == port),
            _ => spec(n.kind).inputs.iter().any(|p| p.id == port),
        }
    }

    /// 自分と、自分が入っているファンクションが全部有効か
    fn alive(&self, n: &Node) -> bool {
        let mut at = Some(n);
        for _ in 0..=self.nodes.len() {
            match at {
                Some(n) if !n.enabled => return false,
                Some(n) if n.parent.is_empty() => return true,
                Some(n) => at = self.node(&n.parent),
                None => return false,
            }
        }
        false
    }

    /// 入口 (to, to_port) につないだ線が、最後に届く働く部品の入口。ファンクションの入口・出口は通り抜ける
    fn targets(&self, to: &str, to_port: &str, depth: usize, out: &mut Vec<(String, String)>) -> Result<()> {
        if depth > MAX_NODES {
            bail!("ファンクションの入口と出口だけで線が輪になっています");
        }
        let Some(n) = self.node(to) else { return Ok(()) };
        let through: Vec<&Edge> = match n.kind {
            NodeKind::Function => match self.nodes.iter().find(|c| c.parent == n.id && c.kind == NodeKind::FnInput && c.id == to_port) {
                Some(inp) if self.alive(inp) => self.edges.iter().filter(|e| e.from == inp.id).collect(),
                _ => vec![],
            },
            NodeKind::FnOutput if self.alive(n) => self.edges.iter().filter(|e| e.from == n.parent && e.port == n.id).collect(),
            NodeKind::FnOutput | NodeKind::FnInput => vec![],
            _ => {
                out.push((to.to_string(), to_port.to_string()));
                vec![]
            }
        };
        for e in through {
            self.targets(&e.to, &e.to_port, depth + 1, out)?;
        }
        Ok(())
    }

    /// 階層を平らに展開した図: 働く部品だけを残し、ファンクションの入口・出口を通る線を、働く部品どうしの線につなぎ直す。
    /// エンジンはこの図をたどる。無効なファンクションの中のノードは無効にする。線の順は、元の線の順のまま
    pub fn flatten(&self) -> Result<Workflow> {
        let mut edges: Vec<Edge> = Vec::new();
        for e in &self.edges {
            if self.node(&e.from).is_none_or(|n| n.kind.is_structure()) {
                continue;
            }
            let mut reached = Vec::new();
            self.targets(&e.to, &e.to_port, 0, &mut reached)?;
            for (to, to_port) in reached {
                let edge = Edge { from: e.from.clone(), port: e.port.clone(), to, to_port };
                if !edges.contains(&edge) {
                    edges.push(edge);
                }
            }
        }
        let nodes = self
            .nodes
            .iter()
            .filter(|n| !n.kind.is_structure())
            .map(|n| Node { enabled: self.alive(n), parent: String::new(), ..n.clone() })
            .collect();
        Ok(Workflow { nodes, edges })
    }

    /// ノードの出口から線でつながる有効なノードと、その入口（線の順）
    pub fn next<'a>(&'a self, from: &'a str, port: &'a str) -> impl Iterator<Item = (&'a Node, &'a str)> + 'a {
        self.edges
            .iter()
            .filter(move |e| e.from == from && e.port == port)
            .filter_map(|e| self.node(&e.to).map(|n| (n, e.to_port.as_str())))
            .filter(|(n, _)| n.enabled)
    }
}

/// 全部の階層を合わせた数
const MAX_NODES: usize = 300;
const MAX_EDGES: usize = 600;
const MAX_RULES: usize = 20;
const MAX_TEXT: usize = 20_000;

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// 設定を決まりに合わせて整える（知らない設定は落とし、数値は範囲に収め、選べない値は断る）
fn clean_config(n: &Node) -> Result<Map<String, Value>> {
    let mut config = Map::new();
    for f in spec(n.kind).fields {
        let Some(v) = n.config.get(f.key) else { continue };
        let v = match f.kind {
            FieldKind::Number { min, max, .. } => match v.as_f64() {
                Some(x) if x.is_finite() && (min..=max).contains(&x) => v.clone(),
                Some(x) if x.is_finite() => Value::from(x.clamp(min, max)),
                _ => bail!("{} の「{}」は数値にしてください", n.name(), f.label),
            },
            FieldKind::Bool { .. } => match v.as_bool() {
                Some(b) => Value::Bool(b),
                None => bail!("{} の「{}」は ON か OFF にしてください", n.name(), f.label),
            },
            FieldKind::Select { options, .. } => match v.as_str() {
                Some(x) if options.iter().any(|(o, _)| *o == x) => Value::from(x),
                _ => bail!("{} の「{}」が選べる値ではありません", n.name(), f.label),
            },
            FieldKind::Choices { options, .. } => {
                let picked: Vec<Value> = v
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).filter(|s| options.iter().any(|(o, _)| o == s)).map(Value::from).collect())
                    .unwrap_or_default();
                Value::Array(picked)
            }
            FieldKind::Text { .. } => match v.as_str() {
                Some(x) if x.len() <= MAX_TEXT => Value::from(x),
                Some(_) => bail!("{} の「{}」が長すぎます", n.name(), f.label),
                None => bail!("{} の「{}」は文にしてください", n.name(), f.label),
            },
            FieldKind::Rules => {
                let rules: Vec<Rule> = serde_json::from_value(v.clone()).map_err(|_| anyhow::anyhow!("{} のルールが読めません", n.name()))?;
                if rules.len() > MAX_RULES {
                    bail!("{} のルールは {MAX_RULES} 個までです", n.name());
                }
                serde_json::to_value(rules)?
            }
        };
        config.insert(f.key.to_string(), v);
    }
    Ok(config)
}

/// ルールが、条件の入口に来る項目で使えるか
fn check_rule(n: &Node, r: &Rule, info: &FlowInfo) -> Result<()> {
    let Some(f) = item_field(&r.field) else { bail!("{} のルールに知らない項目があります: {}", n.name(), r.field) };
    // 遂行の条件は、順番が来た時のチケットで確かめる。流れてきた時にしか無い値（出来事の中身・GitHub の変化）は、その時にはもう無い
    if n.kind == NodeKind::Gate && (f.event.is_some() || f.flow == Some(Flow::Changes)) {
        bail!("{} の「{}」は流れてきた時にしか無い値なので、遂行の条件には使えません（チケットの項目と全体の値を使えます）", n.name(), f.label);
    }
    if info.flow.is_none() {
        return Ok(()); // 何もつながっていない条件は、つないだ時に確かめる
    }
    // チケットの項目は、GitHub の変化にも使える（その変化を扱うチケットの値）
    if let Some(want) = f.flow
        && info.flow != Some(want)
        && !(want == Flow::Tasks && info.flow == Some(Flow::Changes))
    {
        bail!("{} の「{}」は{}の項目なので、ここでは使えません", n.name(), f.label, want.label());
    }
    if let Some(ev) = f.event
        && info.event.as_deref() != Some(ev)
    {
        bail!("{} の「{}」は、出来事「{}」の後ろでだけ使えます", n.name(), f.label, event_label(ev));
    }
    let ty = type_name(&f.value);
    if !OPS.iter().any(|(op, _, t)| *op == r.op && *t == ty) {
        bail!("{} の「{}」に比べ方「{}」は使えません", n.name(), f.label, r.op);
    }
    let ok = match &f.value {
        ValueType::Number { .. } => r.value.as_f64().is_some_and(f64::is_finite),
        ValueType::Bool => true,
        ValueType::Text => r.value.is_string(),
        // 開発の段階は設定で変わるので、ここでは選べる値と突き合わせない（消した段階を指すルールは、どのチケットにも当たらないだけ）
        ValueType::Select { .. } if f.key == "phase" => r.value.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
        ValueType::Select { options } => {
            r.value.as_array().is_some_and(|a| a.iter().all(|v| v.as_str().is_some_and(|s| options.iter().any(|(o, _)| o == s))))
        }
    };
    if !ok {
        bail!("{} の「{}」の値が不正です", n.name(), f.label);
    }
    Ok(())
}

/// 保存してよい図か確かめ、設定を決まりに合わせて整えて返す
pub fn validate(mut wf: Workflow) -> Result<Workflow> {
    if wf.nodes.len() > MAX_NODES || wf.edges.len() > MAX_EDGES {
        bail!("ノードは {MAX_NODES} 個、線は {MAX_EDGES} 本までです");
    }
    let mut ids = BTreeSet::new();
    for n in &mut wf.nodes {
        if !valid_id(&n.id) {
            bail!("ノードの id が不正です: {:?}", n.id);
        }
        if !ids.insert(n.id.clone()) {
            bail!("ノードの id が重なっています: {}", n.id);
        }
        if !n.x.is_finite() || !n.y.is_finite() {
            bail!("{} の位置が不正です", n.id);
        }
        if n.title.chars().count() > 40 {
            bail!("{} の名前は40字までです", n.id);
        }
        n.config = clean_config(n)?;
    }
    for n in &wf.nodes {
        if n.parent.is_empty() {
            if matches!(n.kind, NodeKind::FnInput | NodeKind::FnOutput) {
                bail!("{}（{}）はファンクションの中にだけ置けます", n.name(), spec(n.kind).label);
            }
            continue;
        }
        if wf.node(&n.parent).is_none_or(|p| p.kind != NodeKind::Function) {
            bail!("{} が入っているファンクションがありません: {}", n.name(), n.parent);
        }
        // 自分の中に自分が入っていないか（上へたどって最上位に着く）
        let mut at = n;
        for _ in 0..wf.nodes.len() {
            match wf.node(&at.parent) {
                Some(p) => at = p,
                None => break,
            }
        }
        if !at.parent.is_empty() {
            bail!("{} が自分の中に入っています", n.name());
        }
    }
    let mut seen = BTreeSet::new();
    for e in &wf.edges {
        let (Some(from), Some(to)) = (wf.node(&e.from), wf.node(&e.to)) else {
            bail!("線の端のノードがありません: {} → {}", e.from, e.to);
        };
        if from.parent != to.parent {
            bail!("{} と {} は別のファンクションの中にあるので、直接つなげません（入口・出口を通してつなぎます）", from.name(), to.name());
        }
        if !wf.has_out(from, &e.port) {
            bail!("{} に出口「{}」はありません", from.name(), e.port);
        }
        if to.kind == NodeKind::FnInput {
            bail!("{}はファンクションの入口なので、中からは線を受け取れません", to.name());
        }
        if spec(to.kind).input == Input::None {
            bail!("{}はきっかけなので、線を受け取れません", to.name());
        }
        if !wf.has_in(to, &e.to_port) {
            bail!("{} に入口「{}」はありません", to.name(), e.to_port);
        }
        if !seen.insert((e.from.clone(), e.port.clone(), e.to.clone(), e.to_port.clone())) {
            bail!("同じ線が2本あります: {} → {}", from.name(), to.name());
        }
    }
    // 項目の種類・輪・ルールは、エンジンがたどる平らな図で確かめる（ファンクションの境で途切れさせない）
    let flat = wf.flatten()?;
    let order = topo_order(&flat)?;
    let flows = infer_flows(&flat, &order)?;
    for n in &flat.nodes {
        let info = flows.get(n.id.as_str()).cloned().unwrap_or_default();
        if matches!(n.kind, NodeKind::Filter | NodeKind::Gate) {
            for r in n.rules() {
                check_rule(n, &r, &info)?;
            }
        }
        if (n.kind == NodeKind::GithubChanges || (n.kind == NodeKind::FindTasks && n.flag("refresh_watches"))) && info.sync_only {
            bail!("{}は GitHub を見るのに時間がかかるので、チケットの出来事の後ろにはつなげません", n.name());
        }
    }
    Ok(wf)
}

/// ノードの設定に、渡したキーだけを上書きする。その部品に無い設定は断る
/// （validate は知らない設定を黙って落とすので、変えたつもりで変わらない、を起こさない）
fn set_config(n: &mut Node, config: Map<String, Value>) -> Result<()> {
    let fields = spec(n.kind).fields;
    for (key, value) in config {
        let Some(f) = fields.iter().find(|f| f.key == key) else {
            bail!("{} に設定「{key}」はありません（設定: {}）", n.name(), fields.iter().map(|f| f.key).collect::<Vec<_>>().join(" / "));
        };
        // 複数選ぶ設定は、validate が選べない値を黙って落とす。空になった一覧は「絞らない」と読まれるので、ここで断る
        if let FieldKind::Choices { options, .. } = &f.kind {
            let picked = value.as_array().filter(|a| a.iter().all(|v| v.as_str().is_some_and(|s| options.iter().any(|(o, _)| *o == s))));
            if picked.is_none() {
                let options = options.iter().map(|(o, _)| *o).collect::<Vec<_>>().join(" / ");
                bail!("{} の「{}」は、選べる値の配列にしてください（選べる値: {options}）", n.name(), f.label);
            }
        }
        n.config.insert(key, value);
    }
    Ok(())
}

/// 図のノード1つだけを直した図を返す（アシスタントが使う）。有効・無効と、設定のうち渡したキーだけを変え、ほかのノードと線は触らない。
/// 保存してよい図かは、保存の時に validate で確かめる
pub fn edit_node(mut wf: Workflow, id: &str, enabled: Option<bool>, config: Option<Map<String, Value>>) -> Result<Workflow> {
    let Some(n) = wf.nodes.iter_mut().find(|n| n.id == id) else {
        bail!("ノード {id} は図にありません");
    };
    if let Some(v) = enabled {
        n.enabled = v;
    }
    set_config(n, config.unwrap_or_default())?;
    Ok(wf)
}

/// アシスタントが図を組み替える時の入力: 足すノード・足す線・消すノード・消す線
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GraphEdit {
    #[serde(default)]
    pub add_nodes: Vec<NewNode>,
    #[serde(default)]
    pub add_edges: Vec<Link>,
    #[serde(default)]
    pub remove_nodes: Vec<String>,
    #[serde(default)]
    pub remove_edges: Vec<Link>,
}

/// 足すノード。id と位置は Belph が決める
#[derive(Debug, Clone, Deserialize)]
pub struct NewNode {
    /// この入力の中だけで通じる仮の名前。足す線の端と、ほかの足すノードの parent に書ける
    #[serde(default, rename = "ref")]
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub title: String,
    /// 入れるファンクションの id（最上位は空）
    #[serde(default)]
    pub parent: String,
    pub config: Option<Map<String, Value>>,
}

/// 線。読む時の名前（toPort）でも書ける
#[derive(Debug, Clone, Deserialize)]
pub struct Link {
    pub from: String,
    pub port: String,
    pub to: String,
    #[serde(default = "in_port", alias = "toPort")]
    pub to_port: String,
}

/// 組み替えた図と、足したノード（仮の名前, 振った id）、消したノードの id（中のノードを含む）
#[derive(Debug, Clone, PartialEq)]
pub struct GraphEdited {
    pub workflow: Workflow,
    pub added: Vec<(String, String)>,
    pub removed: Vec<String>,
}

fn kind_id(kind: NodeKind) -> String {
    serde_json::to_value(kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

// 図の列の位置と間隔。ノードの間を、線の曲がりと出口の名前（はい・いいえ）が収まる幅だけ空ける
const COL_X: f64 = 16.0;
const COL_PITCH: f64 = 296.0;
// 足すノードの置き場所。列の間隔は既定の図と同じ。ノードの大きさは画面の図と同じ
const SLOT_X: [f64; 4] = [COL_X, COL_X + COL_PITCH, COL_X + COL_PITCH * 2.0, COL_X + COL_PITCH * 3.0];
const SLOT_Y: f64 = 40.0;
const SLOT_ROW: f64 = 180.0;
/// 足すノードと、上下のノードの間に空ける幅
const SLOT_GAP: f64 = 24.0;
const NODE_W: f64 = 208.0;
const NODE_H: f64 = 96.0;
const FN_PORTS_TOP: f64 = 84.0;
const FN_PORT_ROW: f64 = 22.0;

impl Workflow {
    /// 画面に出るノードの高さ。ファンクションは、入口・出口の数だけ伸びる
    fn height(&self, n: &Node) -> f64 {
        if n.kind != NodeKind::Function {
            return NODE_H;
        }
        let count = |kind| self.nodes.iter().filter(|c| c.parent == n.id && c.kind == kind).count();
        let ports = count(NodeKind::FnInput).max(count(NodeKind::FnOutput));
        NODE_H.max(FN_PORTS_TOP + FN_PORT_ROW * ports as f64 + 8.0)
    }

    /// 階層 parent の中で、どのノードにも重ならず、上下に間が空く最初の置き場所（左上から右へ、行が埋まったら下の行へ）
    fn free_slot(&self, parent: &str) -> (f64, f64) {
        let here: Vec<(&Node, f64)> = self.nodes.iter().filter(|n| n.parent == parent).map(|n| (n, self.height(n))).collect();
        let free = |x: f64, y: f64| !here.iter().any(|(n, h)| (n.x - x).abs() < NODE_W && y < n.y + h + SLOT_GAP && n.y < y + NODE_H + SLOT_GAP);
        let mut y = SLOT_Y;
        loop {
            if let Some(x) = SLOT_X.into_iter().find(|x| free(*x, y)) {
                return (x, y);
            }
            y += SLOT_ROW;
        }
    }

    /// ノードと、その中のノード（ファンクションなら）と、それらにつながる線を消す。消したノードの id を返す。
    /// ファンクションの入口・出口を消したら、外でその入口・出口につないだ線も消す
    fn remove_node(&mut self, id: &str) -> Vec<String> {
        let port_of = self.node(id).filter(|n| matches!(n.kind, NodeKind::FnInput | NodeKind::FnOutput)).map(|n| n.parent.clone());
        let mut dead = vec![id.to_string()];
        let mut at = 0;
        while at < dead.len() {
            let inside: Vec<String> = self.nodes.iter().filter(|n| n.parent == dead[at] && !dead.contains(&n.id)).map(|n| n.id.clone()).collect();
            dead.extend(inside);
            at += 1;
        }
        self.nodes.retain(|n| !dead.contains(&n.id));
        self.edges.retain(|e| {
            let uses_port = port_of.as_deref().is_some_and(|f| (e.to == f && e.to_port == id) || (e.from == f && e.port == id));
            !dead.contains(&e.from) && !dead.contains(&e.to) && !uses_port
        });
        dead
    }
}

/// 図にノードと線を足し、消した図を返す（アシスタントが使う）。書かれなかったノードと線は触らない。
/// 消す → 足す、の順に当てるので、消したノードの場所に足せる。
/// 足すノードの id は Belph が振る（部品の種類_1, 種類_2…。画面で足した時と同じ形）。
/// 働く部品の id は保存してある状態の鍵なので、この入力で消したノードの id は振り直さない（消したノードの状態を、足したノードが引き継がない）。
/// 保存してよい図か（線の端があるか・出口と入口があるか・項目の種類が合うか・輪にならないか）は、保存の時に validate で確かめる
pub fn edit_graph(mut wf: Workflow, edit: GraphEdit) -> Result<GraphEdited> {
    if edit.add_nodes.is_empty() && edit.add_edges.is_empty() && edit.remove_nodes.is_empty() && edit.remove_edges.is_empty() {
        bail!("足す物も消す物もありません（add_nodes / add_edges / remove_nodes / remove_edges のどれかを渡します）");
    }
    let mut taken: BTreeSet<String> = wf.nodes.iter().map(|n| n.id.clone()).collect();
    for e in &edit.remove_edges {
        let Some(at) = wf.edges.iter().position(|x| x.from == e.from && x.port == e.port && x.to == e.to && x.to_port == e.to_port) else {
            bail!("消す線がありません: {} の出口「{}」 → {} の入口「{}」", e.from, e.port, e.to, e.to_port);
        };
        wf.edges.remove(at);
    }
    let mut removed: Vec<String> = Vec::new();
    for id in &edit.remove_nodes {
        if !taken.contains(id) {
            bail!("ノード {id} は図にありません");
        }
        // 先に消したファンクションの中にあったノードは、もう消えている
        if wf.node(id).is_some() {
            removed.extend(wf.remove_node(id));
        }
    }
    // 仮の名前 → 振った id。足すノードどうしが、並びの順に関わらず指し合えるよう、先に全部振る
    let mut refs: BTreeMap<&str, String> = BTreeMap::new();
    let mut added = Vec::new();
    for new in &edit.add_nodes {
        let kind: NodeKind = serde_json::from_value(Value::from(new.kind.as_str()))
            .map_err(|_| anyhow::anyhow!("部品の種類 {} はありません（種類: {}）", new.kind, ALL_KINDS.iter().map(|k| kind_id(*k)).collect::<Vec<_>>().join(" / ")))?;
        let id = (1..).map(|i| format!("{}_{i}", kind_id(kind))).find(|id| !taken.contains(id)).unwrap_or_default();
        taken.insert(id.clone());
        let name = new.name.trim();
        if !name.is_empty() && refs.insert(name, id.clone()).is_some() {
            bail!("ref「{name}」が2つあります");
        }
        added.push((kind, id));
    }
    // 線の端に書かれた名前が、仮の名前なのかノードの id なのかを、取り違えない
    if let Some(name) = refs.keys().find(|name| taken.contains(**name)) {
        bail!("ref「{name}」は、ノードの id と同じです。別の名前にしてください");
    }
    let resolve = |name: &str| refs.get(name).cloned().unwrap_or_else(|| name.to_string());
    for (new, (kind, id)) in edit.add_nodes.iter().zip(&added) {
        let parent = resolve(new.parent.trim());
        let (x, y) = wf.free_slot(&parent);
        let mut n = Node { id: id.clone(), kind: *kind, title: new.title.trim().to_string(), config: Map::new(), x, y, enabled: true, parent };
        set_config(&mut n, new.config.clone().unwrap_or_default())?;
        wf.nodes.push(n);
    }
    for e in &edit.add_edges {
        let (from, to) = (resolve(&e.from), resolve(&e.to));
        // ファンクションの出口・入口の名前は、中に置いた「出口」「入口」の id。この入力で足した物なら、仮の名前で書かれている
        let is_fn = |id: &str| wf.node(id).is_some_and(|n| n.kind == NodeKind::Function);
        let port = if is_fn(&from) { resolve(&e.port) } else { e.port.clone() };
        let to_port = if is_fn(&to) { resolve(&e.to_port) } else { e.to_port.clone() };
        wf.edges.push(Edge { from, port, to, to_port });
    }
    let added = edit.add_nodes.iter().zip(added).map(|(new, (_, id))| (new.name.trim().to_string(), id)).collect();
    Ok(GraphEdited { workflow: wf, added, removed })
}

/// アシスタントに見せるノード1つ: id・名前・種類・入っているファンクション・有効か・設定値。
/// 設定値は、保存していない項目も既定の値で埋める（どの設定があるかが分かるように）
pub fn node_view(n: &Node) -> Value {
    let config: Map<String, Value> = spec(n.kind)
        .fields
        .into_iter()
        .map(|f| {
            let v = match f.kind {
                FieldKind::Number { .. } => json!(n.num(f.key)),
                FieldKind::Bool { .. } => json!(n.flag(f.key)),
                FieldKind::Select { .. } => json!(n.select(f.key)),
                FieldKind::Choices { .. } => json!(n.choices(f.key)),
                FieldKind::Text { .. } => json!(n.text(f.key)),
                FieldKind::Rules => json!(n.rules()),
            };
            (f.key.to_string(), v)
        })
        .collect();
    json!({ "id": n.id, "name": n.name(), "kind": n.kind, "parent": n.parent, "enabled": n.enabled, "config": config })
}

/// アシスタントに見せる図の見取り図: 全部のノードの id・名前・種類・入っているファンクション・有効か。
/// 設定値と線は、階層ごとに読ませる（AI エージェントの指示文が長く、全部を一度に返すと大きすぎる）
pub fn overview(wf: &Workflow) -> Vec<Value> {
    wf.nodes.iter().map(|n| json!({ "id": n.id, "name": n.name(), "kind": n.kind, "parent": n.parent, "enabled": n.enabled })).collect()
}

/// アシスタントに見せる階層1つ: parent（ファンクションの id。最上位は空）のすぐ中にあるノード（設定値つき）と、その間の線
pub fn level_view(wf: &Workflow, parent: &str) -> Result<Value> {
    if !parent.is_empty() && wf.node(parent).is_none_or(|n| n.kind != NodeKind::Function) {
        bail!("ファンクション {parent} は図にありません（parent には、種類が function のノードの id か、最上位を読む \"\" を渡します）");
    }
    let nodes: Vec<Value> = wf.nodes.iter().filter(|n| n.parent == parent).map(node_view).collect();
    // 線の両端は同じ階層にある（validate が確かめている）
    let edges: Vec<&Edge> = wf.edges.iter().filter(|e| wf.node(&e.from).is_some_and(|n| n.parent == parent)).collect();
    Ok(json!({ "nodes": nodes, "edges": edges }))
}

/// 輪になっていないか確かめ、線の向きに並べたノードの id を返す
fn topo_order(wf: &Workflow) -> Result<Vec<String>> {
    let mut indeg: BTreeMap<&str, usize> = wf.nodes.iter().map(|n| (n.id.as_str(), 0)).collect();
    for e in &wf.edges {
        *indeg.get_mut(e.to.as_str()).unwrap() += 1;
    }
    let mut ready: Vec<&str> = indeg.iter().filter(|(_, d)| **d == 0).map(|(id, _)| *id).collect();
    let mut order = Vec::new();
    while let Some(id) = ready.pop() {
        order.push(id.to_string());
        for e in wf.edges.iter().filter(|e| e.from == id) {
            let d = indeg.get_mut(e.to.as_str()).unwrap();
            *d -= 1;
            if *d == 0 {
                ready.push(e.to.as_str());
            }
        }
    }
    if order.len() < wf.nodes.len() {
        let stuck = wf.nodes.iter().find(|n| !order.contains(&n.id)).map(|n| n.name()).unwrap_or_default();
        bail!("線が輪になっています（{stuck} を含む）");
    }
    Ok(order)
}

/// ノードの入口に来る項目
#[derive(Debug, Clone, Default)]
struct FlowInfo {
    flow: Option<Flow>,
    /// どの線もこの出来事から（条件を通って）来る。その出来事にだけある項目が使える
    event: Option<String>,
    /// チケットの出来事から来る（その場で終わらせる流れ）
    sync_only: bool,
}

/// 各ノードの入口に来る項目の種類を、きっかけから線の順に決める。種類が合わないつなぎ方は断る
fn infer_flows<'a>(wf: &'a Workflow, order: &[String]) -> Result<BTreeMap<&'a str, FlowInfo>> {
    let mut inbound: BTreeMap<&str, FlowInfo> = BTreeMap::new();
    for id in order {
        let n = wf.node(id).unwrap();
        let here = inbound.get(n.id.as_str()).cloned().unwrap_or_default();
        let s = spec(n.kind);
        let event = (n.kind == NodeKind::Event).then(|| n.select("event"));
        for e in wf.edges.iter().filter(|e| e.from == n.id) {
            let p = s.ports.iter().find(|p| p.id == e.port).unwrap();
            let out = match p.out {
                Out::Fixed(f) => Some(f),
                Out::Same => here.flow,
                Out::ByEvent => Some(event_flow(event.as_deref().unwrap_or_default())),
            };
            let Some(out) = out else { continue };
            let from_event = match n.kind {
                NodeKind::Event => event.clone(),
                NodeKind::Filter | NodeKind::Gate | NodeKind::Stages => here.event.clone(),
                _ => None,
            };
            let sync_only = here.sync_only || matches!(event.as_deref(), Some("settled" | "run_error"));
            let to = wf.node(&e.to).unwrap();
            if spec(to.kind).input == Input::Items && out == Flow::Tick {
                bail!("{}はチケットか GitHub の変化を受け取ります（合図がつながっています）", to.name());
            }
            if to.kind == NodeKind::Agent && to.select("session") == SESSION_TASK && out == Flow::Tick {
                bail!("{}はチケットの会話で作業させるので、チケットか GitHub の変化を受け取ります（合図がつながっています）", to.name());
            }
            let slot = inbound.entry(to.id.as_str()).or_default();
            // 条件は来たものをそのまま流すので、種類の違う項目を混ぜない（AI エージェントなどは混ざってよい）
            if matches!(to.kind, NodeKind::Filter | NodeKind::Gate | NodeKind::Stages)
                && let Some(f) = slot.flow.filter(|f| *f != out)
            {
                bail!("{}に{}と{}が両方つながっています。条件には同じ種類の項目だけをつなげます", to.name(), f.label(), out.label());
            }
            // 別の出来事から来る線が混ざる時は、その出来事にだけある値が無い項目も来る
            slot.event = if slot.flow.is_none() || slot.event == from_event { from_event } else { None };
            slot.flow = Some(out);
            slot.sync_only |= sync_only;
        }
    }
    Ok(inbound)
}

// ---- 既定の図 ----

fn cfg(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn rule(field: &str, op: &str, value: Value) -> Value {
    json!({ "field": field, "op": op, "value": value })
}

/// 既定の図: Belph の自走（開発のチケットの進め方・PR レビューを含む）を、汎用の部品の組み合わせで組んだもの。
/// 最上位は「5分ごと → 収集 → 整理 → 遂行」。
/// - 収集: 外（GitHub・業務の出どころ）を見て、起きたことと新しい仕事を集める
/// - 整理: チケットごとに次の一手を決める（振り分ける・推進役に判断させる・人に回す・待つ）。AI に作業はさせない
/// - 遂行: 整理が決めたチケットを、遂行の条件を満たしたものから実行役に作業させる
///
/// 出来事（チケットが止まった・エラー・レビューの終わりなど）は5分を待たずに、整理の中のきっかけから入る。
/// 働く部品の id は保存してある状態（前回見た GitHub の様子・数えた回数・順番待ち）の鍵なので変えない
pub fn default_workflow() -> Workflow {
    use crate::prompts;
    use NodeKind as K;
    // 列の位置。処理が進むごとに1列右へ置き、列の番号が順番になる。行の位置は、線どうしの交わりが少なく、
    // 線がほかのノードの上を通らない高さ（上を通らないことは workflowGraph.test.ts が確かめる）。広い階層は、画面が縮めて全体を出す
    const C0: f64 = COL_X;
    const C1: f64 = COL_X + COL_PITCH;
    const C2: f64 = COL_X + COL_PITCH * 2.0;
    const C3: f64 = COL_X + COL_PITCH * 3.0;
    const C4: f64 = COL_X + COL_PITCH * 4.0;
    const C5: f64 = COL_X + COL_PITCH * 5.0;
    let n = |id: &str, kind, title: &str, config: Value, x, y| Node {
        id: id.into(),
        kind,
        title: title.into(),
        config: cfg(config),
        x,
        y,
        enabled: true,
        parent: String::new(),
    };
    let func = |id: &str, title: &str, x, y| n(id, K::Function, title, Value::Null, x, y);
    let input = |id: &str, title: &str, x, y| n(id, K::FnInput, title, Value::Null, x, y);
    let output = |id: &str, title: &str, x, y| n(id, K::FnOutput, title, Value::Null, x, y);
    let inside = |parent: &str, nodes: Vec<Node>| nodes.into_iter().map(|n| Node { parent: parent.into(), ..n }).collect::<Vec<_>>();
    let e = |from: &str, port: &str, to: &str| Edge { from: from.into(), port: port.into(), to: to.into(), to_port: "in".into() };
    // ファンクションの入口へつなぐ線（入口の名前は、中に置いた「入口」の id）
    let into = |from: &str, port: &str, to: &str, to_port: &str| Edge { from: from.into(), port: port.into(), to: to.into(), to_port: to_port.into() };
    let off = Value::Null;
    let worker = |prompt: &str| json!({ "session": SESSION_TASK, "prompt": prompt });
    let pusher_tools = json!(["list_tasks", "get_task", "create_task", "update_task", "push_task", "hand_off_task", "get_profile", "approve"]);
    let mut nodes = Vec::new();
    let mut edges = Vec::new();

    // ==== 最上位: 5分ごとに集め、チケットごとに次の一手を決め、決まったチケットを実行役に作業させる ====
    nodes.extend([
        n("every_5min", K::Schedule, "5分ごと", json!({ "every": 5, "unit": "min" }), C0, 160.0),
        func("collect", "収集", C1, 40.0),
        func("organize", "整理", C2, 60.0),
        func("execute", "遂行", C3, 60.0),
    ]);
    edges.extend([
        into("every_5min", "out", "collect", "c_tick"),
        into("collect", "c_changes", "organize", "o_changes"),
        into("collect", "c_none", "organize", "o_none"),
        // GitHub を見た後に、待っていた PR・Issue を確かめる（同じ gh の結果を使う）
        into("every_5min", "out", "organize", "o_patrol"),
        // 整理が「実行役に作業させる」と決めたチケットだけが、遂行へ流れる
        into("organize", "o_run", "execute", "x_in"),
    ]);

    // ==== 収集: 外で起きたことを集める。GitHub の変化は整理へ渡し、新しい仕事はチケットにする ====
    nodes.extend(inside(
        "collect",
        vec![
            input("c_tick", "5分ごとの合図", C0, 320.0),
            n("requested", K::Event, "チャットで収集を頼まれた", json!({ "event": "requested", "note": prompts::DEFAULT_NOTE_REQUESTED }), C0, 40.0),
            n("github", K::GithubChanges, "GitHub で前回から変わったこと", json!({ "note": "GitHub で変化があった" }), C1, 240.0),
            // チケットの無い PR・Issue の変化は、新しい仕事かもしれないので収集役へ
            n(
                "new_work",
                K::Filter,
                "チケットの無い PR・Issue の変化？",
                json!({ "rules": [rule("has_task", "is_false", off.clone()), rule("change", "not_in", json!(["pr_new_head", "pr_closed"]))] }),
                C2,
                120.0,
            ),
            output("c_changes", "GitHub の変化", C3, 180.0),
            output("c_none", "変化が無かった", C3, 320.0),
            n(
                "collector",
                K::Agent,
                "収集役: 新しい仕事を拾ってチケットにする",
                json!({
                    "system": prompts::default_collector(),
                    "prompt": prompts::DEFAULT_COLLECTOR_PROMPT,
                    "tools": ["list_tasks", "get_task", "create_task", "update_task", "get_profile", "approve"],
                }),
                C3,
                40.0,
            ),
        ],
    ));
    edges.extend([
        e("c_tick", "out", "github"),
        e("fix_done_look", "out", "github"),
        e("github", "out", "c_changes"),
        e("github", "none", "c_none"),
        e("github", "out", "new_work"),
        e("new_work", "yes", "collector"),
        e("requested", "out", "collector"),
    ]);

    // ==== 整理: チケットごとに次の一手を決める。何が起きてチケットを見ることになったかで、ファンクションを分ける ====
    // 左の列は「外から来る合図」、中の2列は「決める」ファンクション、右の列は決めた先（実行役に作業させる・推進役に判断させる）
    nodes.extend(inside(
        "organize",
        vec![
            input("o_changes", "GitHub の変化", C0, 440.0),
            input("o_patrol", "5分ごとの見回り", C0, 800.0),
            input("o_none", "変化が無かった", C0, 620.0),
            func("route_changes", "GitHub の変化に応じる", C1, 400.0),
            func("waiting", "待っていたことが起きた仕事を再開させる", C1, 760.0),
            func("starting", "新しい仕事を始める（踏む段階を決めてから）", C2, 40.0),
            func("pr_loop", "PR レビューを回す", C1, 240.0),
            func("stopped", "止まった仕事の次の一手を決める", C2, 840.0),
            func("retrying", "エラーで止まった仕事をやり直す", C2, 200.0),
            func("pushing", "推進役に判断させる", C3, 600.0),
            func("idle", "静かな時に、進められることを探す", C1, 580.0),
            output("o_run", "実行役に作業させるチケット", C3, 280.0),
        ],
    ));
    edges.extend([
        // 同じ変化は線の並び順に流れる: PR のレビューを先に出してから、チケットのある変化に応じる
        into("o_changes", "out", "pr_loop", "pr_in"),
        into("o_changes", "out", "route_changes", "rc_in"),
        into("o_changes", "out", "idle", "i_reset"),
        into("o_none", "out", "idle", "i_none"),
        e("route_changes", "rc_fix", "o_run"),
        e("pr_loop", "pr_run", "o_run"),
        into("route_changes", "rc_push", "pushing", "p_changes"),
        into("o_patrol", "out", "waiting", "w_tick"),
        e("waiting", "w_continue", "o_run"),
        into("waiting", "w_human", "stopped", "st_in"),
        into("stopped", "st_push", "pushing", "p_tasks"),
        e("retrying", "r_out", "o_run"),
        e("starting", "s_out", "o_run"),
    ]);

    // ---- 整理 › GitHub の変化に応じる: チケットのある PR・Issue の変化。CI が落ちた・修正を求められた・コンフリクトは
    //      AI を使わずに実行役に直させる。ほかは推進役に判断させる ----
    nodes.extend(inside(
        "route_changes",
        vec![
            input("rc_in", "GitHub の変化", C0, 120.0),
            n(
                "task_change",
                K::Filter,
                "変化した PR・Issue を扱うチケットがある？",
                json!({ "rules": [rule("has_task", "is_true", off.clone()), rule("change", "not_in", json!(["pr_new_head"]))] }),
                C1,
                120.0,
            ),
            n(
                "fixable",
                K::Filter,
                "CI 失敗・修正の依頼・コンフリクトで、担当が AI？",
                json!({ "rules": [
                    rule("change", "in", json!(["ci_failed", "changes_requested", "conflict"])),
                    rule("executor", "in", json!(["background", "desktop"])),
                    rule("running", "is_false", off.clone()),
                ] }),
                C2,
                100.0,
            ),
            n("fix_it", K::TaskAction, "直す指示を決める（CI の失敗・修正の依頼・コンフリクト）", json!({ "op": "instruct", "instructions": prompts::WORKER_FIX_PROMPT }), C3, 40.0),
            output("rc_fix", "実行役に直させる", C4, 40.0),
            output("rc_push", "推進役に判断させる", C4, 180.0),
        ],
    ));
    edges.extend([
        e("rc_in", "out", "task_change"),
        e("task_change", "yes", "fixable"),
        e("fixable", "yes", "fix_it"),
        e("fix_it", "done", "rc_fix"),
        e("fixable", "no", "rc_push"),
    ]);

    // ---- 整理 › 待っていたことが起きた仕事: ブロックのチケットが待つマージ・クローズ・CI の成功が起きたら続きをさせる。担当が人なら次の一手を決める方へ ----
    nodes.extend(inside(
        "waiting",
        vec![
            input("w_tick", "5分ごとの見回り", C0, 180.0),
            n("blocked", K::FindTasks, "ブロックのチケットを全部見る", json!({ "statuses": ["blocked"], "note": "待っていたことが起きたが、担当が AI ではない" }), C1, 180.0),
            n("watch_met", K::Filter, "待っていたマージ・クローズ・CI 成功が起きた？", json!({ "rules": [rule("watch_met", "is_true", off.clone())] }), C2, 180.0),
            n("watch_failed", K::Filter, "PR が未マージで終了・CI 失敗・監視先の取得不可が継続？", json!({ "rules": [rule("watch_failed", "is_true", off.clone())] }), C3, 340.0),
            n("ai_task", K::Filter, "担当が AI？", json!({ "rules": [rule("executor", "in", json!(["background", "desktop"]))] }), C3, 160.0),
            n("continue_work", K::TaskAction, "続きの指示を決める（待っていたことが起きた）", json!({ "op": "instruct", "instructions": prompts::WORKER_WATCH_PROMPT }), C4, 100.0),
            output("w_continue", "実行役に続きをさせる", C5, 40.0),
            output("w_human", "担当が人・監視条件が崩れた（次の一手を決める）", C5, 180.0),
        ],
    ));
    edges.extend([
        e("w_tick", "out", "blocked"),
        e("blocked", "out", "watch_met"),
        e("watch_met", "yes", "ai_task"),
        e("watch_met", "no", "watch_failed"),
        e("watch_failed", "yes", "w_human"),
        e("ai_task", "yes", "continue_work"),
        e("continue_work", "done", "w_continue"),
        e("ai_task", "no", "w_human"),
    ]);

    // ---- 整理 › 新しい仕事を始める: 図の外で生まれた新着のチケット（人・秘書・収集役が作った、担当を AI に変えた、計画役が段階を決めた）を
    //      新着になった時に受け取る。踏む段階が決まっていれば着手させ、決まっていなければ計画役が先に決める（決まると、もう一度ここから着手へ流れる）。
    //      図の中で作ったチケット（PR レビュー・修正）は線で遂行へ流れるので、ここは取りこぼした時の受け皿でしかない ----
    nodes.extend(inside(
        "starting",
        vec![
            n("arrived", K::Event, "チケットが新着になった", json!({ "event": "arrived", "note": "新着" }), C0, 80.0),
            n("startable", K::Filter, "担当が AI（バックグラウンド）？", json!({ "rules": [rule("executor", "in", json!(["background"]))] }), C1, 80.0),
            n("planned", K::Filter, "踏む段階が決まっている？", json!({ "rules": [rule("planned", "is_true", off.clone())] }), C2, 60.0),
            output("s_out", "実行役に着手させる", C5, 40.0),
            n(
                "planner",
                K::Agent,
                "計画役: この仕事が踏む段階を決める",
                json!({ "system": prompts::default_planner(), "prompt": prompts::DEFAULT_PLANNER_PROMPT, "tools": ["get_task", "plan_task", "get_profile", "approve"] }),
                C3,
                120.0,
            ),
            // 計画役が終わると、渡したチケットのうち、まだ着手へ進んでいないものが出口から流れてくる（決まらなかったチケットは、エンジンが人に回す）
            n("decided", K::Filter, "計画役が段階を決めた？", json!({ "rules": [rule("planned", "is_true", off.clone())] }), C4, 120.0),
        ],
    ));
    edges.extend([
        e("planner", "done", "decided"),
        e("decided", "yes", "s_out"),
        e("arrived", "out", "startable"),
        e("startable", "yes", "planned"),
        e("planned", "yes", "s_out"),
        e("planned", "no", "planner"),
    ]);

    // ---- 整理 › PR レビューを回す: push → レビュー → 結論 → 修正 → レビューし直し、の輪。ここで作った（新着にした）レビュー・修正のチケットは、
    //      出口から遂行へ流れて、実行役の枠で動く。上から①②③の順に輪を回る ----
    nodes.extend(inside(
        "pr_loop",
        vec![
            input("pr_in", "GitHub の変化", C0, 80.0),
            func("pr_changes", "① push されたらレビューに出す・閉じたら片付ける", C1, 40.0),
            func("review_result", "② レビューの結論を振り分ける", C1, 200.0),
            func("fix_result", "③ 修正が終わったらレビューし直す", C1, 360.0),
            output("pr_run", "実行役にレビュー・修正させる", C2, 240.0),
        ],
    ));
    edges.extend([
        into("pr_in", "out", "pr_changes", "prc_in"),
        e("pr_changes", "prc_run", "pr_run"),
        e("review_result", "rr_run", "pr_run"),
        e("fix_result", "fr_run", "pr_run"),
    ]);

    // ---- PR レビューを回す › ①: 自分の PR に push があったら、その head のレビューのチケットを新着にする。PR が閉じたら、レビューと修正のチケットを閉じる ----
    nodes.extend(inside(
        "pr_changes",
        vec![
            input("prc_in", "GitHub の変化", C0, 60.0),
            n("pushed", K::Filter, "自分の PR に新しい push があった？", json!({ "rules": [rule("change", "in", json!(["pr_new_head"]))] }), C1, 40.0),
            n("review", K::TaskAction, "その head のレビューのチケットを作る", json!({ "op": "review" }), C2, 40.0),
            output("prc_run", "実行役にレビューさせる", C3, 40.0),
            n("closed", K::Filter, "PR がマージかクローズされた？", json!({ "rules": [rule("change", "in", json!(["pr_closed"]))] }), C1, 180.0),
            n("close_review", K::TaskAction, "レビューと修正のチケットを閉じる", json!({ "op": "close_review" }), C2, 180.0),
        ],
    ));
    edges.extend([
        e("prc_in", "out", "pushed"),
        e("pushed", "yes", "review"),
        e("review", "done", "prc_run"),
        e("prc_in", "out", "closed"),
        e("closed", "yes", "close_review"),
    ]);

    // ---- PR レビューを回す › ②: 直す項目があれば修正のチケットを作り、3回直しても通らない・結果が無い・人の確認が要るなら人に回す。
    //      左から順に確かめ、当てはまった所で出る ----
    nodes.extend(inside(
        "review_result",
        vec![
            n("review_done", K::Event, "レビューが終わった", json!({ "event": "review_done" }), C0, 120.0),
            n("stale", K::Filter, "レビュー中に新しい push があった？", json!({ "rules": [rule("new_push", "is_true", off.clone())] }), C1, 120.0),
            n("review_again", K::TaskAction, "新しい head でレビューし直させる", json!({ "op": "review" }), C2, 60.0),
            n("needs_fix", K::Filter, "直す項目がある？", json!({ "rules": [rule("verdict", "in", json!(["fix"]))] }), C2, 240.0),
            n("round_cap", K::Filter, "直させたのが3回未満？", json!({ "rules": [rule("rounds", "lt", json!(3))] }), C3, 220.0),
            n("fix", K::TaskAction, "修正のチケットを作る（指摘を直させる）", json!({ "op": "fix" }), C4, 120.0),
            output("rr_run", "実行役にレビュー・修正させる", C5, 40.0),
            n("review_stuck", K::TaskAction, "人に回す（直しても通らない）", json!({ "op": "hand_off", "message": prompts::REVIEW_STUCK_MESSAGE }), C4, 260.0),
            n("no_result", K::Filter, "項目の結果を出さずに終わった？", json!({ "rules": [rule("verdict", "in", json!(["none"]))] }), C3, 420.0),
            n("review_no_result", K::TaskAction, "人に回す（結果が無い）", json!({ "op": "hand_off", "message": prompts::REVIEW_NO_RESULT_MESSAGE }), C4, 400.0),
            n("human_left", K::Filter, "人にしか確かめられない項目が残っている？", json!({ "rules": [rule("human_left", "is_true", off.clone())] }), C4, 540.0),
            n("review_human", K::TaskAction, "人に回す（人の確認だけ残る）", json!({ "op": "hand_off", "message": prompts::REVIEW_HUMAN_MESSAGE }), C5, 520.0),
        ],
    ));
    edges.extend([
        e("review_done", "out", "stale"),
        e("stale", "yes", "review_again"),
        e("review_again", "done", "rr_run"),
        e("fix", "done", "rr_run"),
        e("stale", "no", "needs_fix"),
        e("needs_fix", "yes", "round_cap"),
        e("round_cap", "yes", "fix"),
        e("round_cap", "no", "review_stuck"),
        e("needs_fix", "no", "no_result"),
        e("no_result", "yes", "review_no_result"),
        e("no_result", "no", "human_left"),
        e("human_left", "yes", "review_human"),
    ]);

    // ---- PR レビューを回す › ③: 修正が終わったらレビューし直させる。取り下げられたら人に回す ----
    nodes.extend(inside(
        "fix_result",
        vec![
            n("fix_done", K::Event, "PR の修正が終わった", json!({ "event": "fix_done" }), C0, 60.0),
            n("fix_finished", K::Filter, "修正が完了で終わった？", json!({ "rules": [rule("fix_result", "in", json!(["done"]))] }), C1, 60.0),
            n("recheck", K::TaskAction, "レビューし直させる（同じ head でも）", json!({ "op": "review" }), C2, 40.0),
            n("fix_dropped", K::TaskAction, "人に回す（修正の取り下げ）", json!({ "op": "hand_off", "message": prompts::FIX_DROPPED_MESSAGE }), C2, 180.0),
            output("fr_run", "実行役にレビューし直させる", C3, 40.0),
        ],
    ));
    edges.extend([e("fix_done", "out", "fix_finished"), e("fix_finished", "yes", "recheck"), e("recheck", "done", "fr_run"), e("fix_finished", "no", "fix_dropped")]);
    // 収集のきっかけ: 修正の push をすぐレビューに回すため、5分を待たずに GitHub を見る。
    // 同じ出来事のきっかけはノードの並び順に動くので、上の「レビューし直し」の後に置く
    nodes.extend(inside("collect", vec![n("fix_done_look", K::Event, "PR の修正が終わったらすぐ見る", json!({ "event": "fix_done" }), C0, 180.0)]));

    // ---- 整理 › 止まった仕事: 要対応・ブロックになったチケットを、他の仕組みや人が扱っていなければ推進役に判断させる。
    //      前進しないまま2回再開させたら人に回す ----
    nodes.extend(inside(
        "stopped",
        vec![
            n("settled", K::Event, "チケットが要対応・ブロックになった", json!({ "event": "settled", "note": "止まったばかり" }), C0, 40.0),
            input("st_in", "監視結果から進め方を見直す", C0, 180.0),
            n(
                "pushable",
                K::Filter,
                "他の仕組みや人が扱っていないチケット？",
                json!({ "rules": [
                    rule("status", "not_in", json!(["done", "running"])),
                    rule("running", "is_false", off.clone()),
                    rule("ai_waiting", "is_false", off.clone()),
                    rule("queued", "is_false", off.clone()),
                    rule("pr_review", "is_false", off.clone()),
                    rule("paused", "is_false", off.clone()),
                    rule("watching", "is_false", off.clone()),
                    rule("handed_off", "is_false", off.clone()),
                ] }),
                C1,
                120.0,
            ),
            n("push_cap", K::Filter, "再開・監視結果の再判断がそれぞれ2回未満？", json!({ "rules": [rule("pushes", "lt", json!(2)), rule("watch_reviews", "lt", json!(2))] }), C2, 100.0),
            output("st_push", "推進役に判断させる", C3, 40.0),
            n("hand_off", K::TaskAction, "人に回す", json!({ "op": "hand_off" }), C3, 180.0),
        ],
    ));
    edges.extend([
        e("settled", "out", "pushable"),
        e("st_in", "out", "pushable"),
        e("pushable", "yes", "push_cap"),
        e("push_cap", "yes", "st_push"),
        e("push_cap", "no", "hand_off"),
    ]);

    // ---- 整理 › エラーで止まった仕事: 実行役の一時的なエラーは AI を使わずにやり直す ----
    nodes.extend(inside(
        "retrying",
        vec![
            n("run_error", K::Event, "AI の作業がエラーで止まった", json!({ "event": "run_error" }), C0, 40.0),
            n(
                "transient",
                K::Filter,
                "一時的なエラーで、やり直しが3回未満？",
                json!({ "rules": [rule("transient", "is_true", off.clone()), rule("retries", "lt", json!(3))] }),
                C1,
                40.0,
            ),
            n("retry", K::TaskAction, "やり直す時刻を決める（2・4・8分後）", json!({ "op": "retry", "backoff_min": 2 }), C2, 40.0),
            n("retry_work", K::TaskAction, "やり直しの指示を決める（エラーの続きから）", json!({ "op": "instruct", "instructions": prompts::WORKER_RETRY_PROMPT }), C3, 40.0),
            output("r_out", "実行役にやり直させる", C4, 40.0),
        ],
    ));
    edges.extend([e("run_error", "out", "transient"), e("transient", "yes", "retry"), e("retry", "done", "retry_work"), e("retry_work", "done", "r_out")]);

    // ---- 整理 › 推進役に判断させる: 段階を踏む仕事は、受け入れ要件から次の一手を決める推進役へ。ほかは、進めるか人に回すかを決める推進役へ。
    //      入口が2つあるのは、条件には同じ種類の項目（GitHub の変化か、チケットか）だけをつなげるため ----
    nodes.extend(inside(
        "pushing",
        vec![
            input("p_changes", "チケットのある PR・Issue の変化", C0, 40.0),
            input("p_tasks", "止まったチケット", C0, 180.0),
            n("dev_change", K::Filter, "段階を踏む仕事の変化？", json!({ "rules": [rule("phase", "not_in", json!(["none"]))] }), C1, 40.0),
            n("is_dev", K::Filter, "段階を踏む仕事？", json!({ "rules": [rule("phase", "not_in", json!(["none"]))] }), C1, 180.0),
            n(
                "dev_pusher",
                K::Agent,
                "開発の推進役: 受け入れ要件から次の一手を決める",
                json!({ "system": prompts::default_dev_pusher(), "prompt": prompts::DEFAULT_DEV_PUSHER_PROMPT, "tools": pusher_tools.clone() }),
                C2,
                40.0,
            ),
            n(
                "pusher",
                K::Agent,
                "推進役: 止まったチケットを AI が進めるか人に回す",
                json!({ "system": prompts::default_pusher(), "prompt": prompts::DEFAULT_PUSHER_PROMPT, "tools": pusher_tools.clone() }),
                C2,
                180.0,
            ),
        ],
    ));
    edges.extend([
        e("p_changes", "out", "dev_change"),
        e("dev_change", "yes", "dev_pusher"),
        e("dev_change", "no", "pusher"),
        e("p_tasks", "out", "is_dev"),
        e("is_dev", "yes", "dev_pusher"),
        e("is_dev", "no", "pusher"),
    ]);

    // ---- 整理 › 静かな時: 変化がないまま12回（1時間）続いたら、見直し役に AI が進められることが本当にないか考えさせる ----
    nodes.extend(inside(
        "idle",
        vec![
            input("i_none", "変化が無かった", C0, 40.0),
            input("i_reset", "変化があった（数え直す）", C0, 180.0),
            n("quiet", K::Counter, "変化なしが12回（1時間）続いた", json!({ "times": 12, "note": prompts::DEFAULT_NOTE_QUIET }), C1, 100.0),
            n(
                "rethink",
                K::Agent,
                "見直し役: 静かな時に進められることを探す",
                json!({ "system": prompts::default_pusher(), "prompt": prompts::DEFAULT_RETHINK_PROMPT, "tools": pusher_tools }),
                C2,
                100.0,
            ),
        ],
    ));
    edges.extend([e("i_none", "out", "quiet"), into("i_reset", "out", "quiet", "reset"), e("quiet", "reached", "rethink")]);

    // ==== 遂行: 整理が決めたチケットを、条件を満たしたものから実行役に作業させる ====
    // 指示は整理が決めてチケットに付けてくる。指示が無いチケット（新着）は、Belph が作る最初の指示で着手する。
    // 働く部品の id（fix_it・continue_work・retry_work）は、指示を決める部品として整理に残してある（その id で順番待ちに入っていたチケットを捨てないため。
    // 新着の実行役だった start は無くなったので、その順番待ちは外れ、新着のチケットは次の10秒の確認で入り直す）
    nodes.extend(inside(
        "execute",
        vec![
            input("x_in", "実行役に作業させるチケット", C0, 40.0),
            n("ready", K::Gate, "遂行の条件を満たすまで待つ", json!({ "rate_ceiling": 95 }), C1, 40.0),
            n("stages", K::Stages, "再開の指示に、今の段階と残りの受け入れ要件を添える", json!({}), C2, 40.0),
            n("worker", K::Agent, "実行役: チケットの会話で作業する", worker(""), C3, 40.0),
        ],
    ));
    edges.extend([e("x_in", "out", "ready"), e("ready", "out", "stages"), e("stages", "out", "worker")]);

    Workflow { nodes, edges }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node_mut<'a>(wf: &'a mut Workflow, id: &str) -> &'a mut Node {
        wf.nodes.iter_mut().find(|n| n.id == id).unwrap()
    }

    fn filter(id: &str, rules: Value) -> Node {
        Node { id: id.into(), kind: NodeKind::Filter, title: String::new(), config: cfg(json!({ "rules": rules })), x: 0.0, y: 0.0, enabled: true, parent: String::new() }
    }

    /// 既定の図を平らに展開したもの（エンジンがたどる図。階層をまたぐ線を自由に足して確かめるのに使う）
    fn flat() -> Workflow {
        default_workflow().flatten().unwrap()
    }

    fn edge(from: &str, port: &str, to: &str, to_port: &str) -> Edge {
        Edge { from: from.into(), port: port.into(), to: to.into(), to_port: to_port.into() }
    }

    fn part(id: &str, kind: NodeKind, parent: &str) -> Node {
        Node { id: id.into(), kind, title: String::new(), config: Map::new(), x: 0.0, y: 0.0, enabled: true, parent: parent.into() }
    }

    #[test]
    fn targeted_watch_must_run_outside_synchronous_event_handlers() {
        let mut wf = flat();
        node_mut(&mut wf, "blocked").config.insert("refresh_watches".into(), json!(true));
        assert!(validate(wf.clone()).unwrap().node("blocked").unwrap().flag("refresh_watches"));
        wf.edges.push(Edge { from: "settled".into(), port: "out".into(), to: "blocked".into(), to_port: "in".into() });
        assert!(validate(wf).unwrap_err().to_string().contains("チケットの出来事の後ろにはつなげません"));
    }

    #[test]
    fn the_default_workflow_is_valid_and_built_only_from_generic_parts() {
        let wf = default_workflow();
        assert_eq!(validate(wf.clone()).unwrap(), wf);
        let used: BTreeSet<NodeKind> = wf.nodes.iter().map(|n| n.kind).collect();
        assert_eq!(used.len(), ALL_KINDS.len(), "既定の図は全部の部品を使う");
    }

    #[test]
    fn the_top_level_is_a_tick_feeding_collect_organize_and_execute() {
        let wf = default_workflow();
        let top: Vec<(&str, NodeKind)> = wf.nodes.iter().filter(|n| n.parent.is_empty()).map(|n| (n.id.as_str(), n.kind)).collect();
        assert_eq!(
            top,
            vec![("every_5min", NodeKind::Schedule), ("collect", NodeKind::Function), ("organize", NodeKind::Function), ("execute", NodeKind::Function)]
        );
        // 遂行の中にあるのは、遂行の条件・開発の段階と、チケットの会話で作業させる実行役だけ。収集と整理に実行役はいない
        let home = |n: &Node| {
            let mut at = n;
            while let Some(p) = wf.node(&at.parent) {
                at = p;
            }
            at.id.clone()
        };
        for n in wf.nodes.iter().filter(|n| !n.kind.is_structure() && !n.parent.is_empty()) {
            let worker = n.kind == NodeKind::Agent && n.select("session") == SESSION_TASK;
            assert_eq!(home(n) == "execute", worker || matches!(n.kind, NodeKind::Gate | NodeKind::Stages), "{}", n.id);
        }
        // 整理 → 遂行は線1本。実行役への指示は整理が決め、遂行の条件を通って実行役に届く
        assert_eq!(wf.edges.iter().filter(|e| e.from == "organize" && e.to == "execute").count(), 1);
        let flat = wf.flatten().unwrap();
        let into_gate: Vec<&str> = flat.edges.iter().filter(|e| e.to == "ready").map(|e| e.from.as_str()).collect();
        // 図の中で作ったチケット（レビュー・修正）も、線で遂行へ流れる
        assert_eq!(into_gate, vec!["fix_it", "continue_work", "decided", "planned", "review", "review_again", "fix", "recheck", "retry_work"]);
        // 遂行の条件 → 開発の段階 → 実行役
        assert_eq!(flat.next("ready", "out").map(|(n, _)| n.id.as_str()).collect::<Vec<_>>(), vec!["stages"]);
        assert_eq!(flat.next("stages", "out").map(|(n, _)| n.id.as_str()).collect::<Vec<_>>(), vec!["worker"]);
    }

    #[test]
    fn flattening_leaves_only_working_parts_and_rewires_through_function_ports() {
        let flat = flat();
        assert!(flat.nodes.iter().all(|n| !n.kind.is_structure() && n.parent.is_empty()));
        assert_eq!(validate(flat.clone()).unwrap(), flat, "平らな図（ファンクションの無い昔の保存）もそのまま使える");
        assert_eq!(flat.flatten().unwrap(), flat);
        let next = |from: &str, port: &str| flat.next(from, port).map(|(n, p)| format!("{}.{p}", n.id)).collect::<Vec<_>>();
        // 収集 → 整理 → その中のファンクション、と入口を2つ通る線
        assert_eq!(next("github", "out"), vec!["pushed.in", "closed.in", "task_change.in", "quiet.reset", "new_work.in"]);
        // 整理 → 遂行の出口と入口を通る線
        assert_eq!(next("fixable", "yes"), vec!["fix_it.in"]);
        assert_eq!(next("retry", "done"), vec!["retry_work.in"]);
        // 整理の中の、ファンクションからファンクションへの線
        assert_eq!(next("ai_task", "no"), vec!["pushable.in"]);
        assert_eq!(next("is_dev", "yes"), vec!["dev_pusher.in"]);
    }

    #[test]
    fn a_disabled_function_stops_everything_inside_it() {
        let mut wf = default_workflow();
        node_mut(&mut wf, "organize").enabled = false;
        let flat = wf.flatten().unwrap();
        assert!(!flat.node("pusher").unwrap().enabled && !flat.node("pushed").unwrap().enabled);
        assert!(flat.node("github").unwrap().enabled && flat.node("worker").unwrap().enabled);
        assert_eq!(flat.next("github", "out").map(|(n, _)| n.id.as_str()).collect::<Vec<_>>(), vec!["new_work"], "整理へ入る線は切れる（静かな時の見直しも整理の中）");
    }

    #[test]
    fn the_hierarchy_must_be_well_formed() {
        let bad = |f: &dyn Fn(&mut Workflow)| {
            let mut wf = default_workflow();
            f(&mut wf);
            validate(wf).unwrap_err().to_string()
        };
        assert!(bad(&|wf| wf.nodes.push(part("x", NodeKind::FnInput, ""))).contains("ファンクションの中にだけ置けます"));
        assert!(bad(&|wf| wf.nodes.push(part("x", NodeKind::Filter, "nowhere"))).contains("ファンクションがありません"));
        assert!(bad(&|wf| wf.nodes.push(part("x", NodeKind::Filter, "github"))).contains("ファンクションがありません"));
        assert!(bad(&|wf| node_mut(wf, "collect").parent = "collect".into()).contains("自分の中に入っています"));
        // 別のファンクションの中のノードへは、入口・出口を通してつなぐ
        assert!(bad(&|wf| wf.edges.push(edge("github", "out", "pushed", "in"))).contains("別のファンクションの中にある"));
        assert!(bad(&|wf| wf.edges.push(edge("collect", "nope", "organize", "o_changes"))).contains("出口「nope」はありません"));
        assert!(bad(&|wf| wf.edges.push(edge("collect", "c_changes", "organize", "o_run"))).contains("入口「o_run」はありません"));
        assert!(bad(&|wf| wf.edges.push(edge("github", "out", "c_tick", "in"))).contains("ファンクションの入口なので"));
        // ファンクションをまたいでできる輪・合わない項目も、平らにして確かめる
        assert!(bad(&|wf| wf.edges.push(edge("execute", "x_out", "collect", "c_tick"))).contains("出口「x_out」はありません"));
        assert!(bad(&|wf| {
            wf.nodes.push(part("loop_in", NodeKind::FnInput, "starting"));
            wf.edges.push(edge("loop_in", "out", "startable", "in"));
            wf.edges.push(edge("starting", "s_out", "starting", "loop_in"));
        })
        .contains("輪になっています"));
        assert!(bad(&|wf| wf.edges.push(edge("every_5min", "out", "execute", "x_in"))).contains("チケットか GitHub の変化を受け取ります"));
        // 入口と出口だけをつないだ輪
        assert!(bad(&|wf| {
            wf.nodes.extend([part("f", NodeKind::Function, ""), part("f_in", NodeKind::FnInput, "f"), part("f_out", NodeKind::FnOutput, "f")]);
            wf.edges.extend([edge("f_in", "out", "f_out", "in"), edge("f", "f_out", "f", "f_in"), edge("every_5min", "out", "f", "f_in")]);
        })
        .contains("入口と出口だけで線が輪"));
    }

    #[test]
    fn a_new_function_can_wrap_any_parts() {
        // 定期 → [ファンクション: 入口 → チケットを探す → 条件 → 出口] → チケットを操作
        let mut wf = Workflow { nodes: vec![], edges: vec![] };
        wf.nodes.extend([
            part("tick", NodeKind::Schedule, ""),
            part("mine", NodeKind::Function, ""),
            part("m_in", NodeKind::FnInput, "mine"),
            part("find", NodeKind::FindTasks, "mine"),
            filter("old", json!([rule("idle_min", "gt", json!(60))])),
            part("m_out", NodeKind::FnOutput, "mine"),
            part("act", NodeKind::TaskAction, ""),
        ]);
        node_mut(&mut wf, "old").parent = "mine".into();
        wf.edges.extend([
            edge("tick", "out", "mine", "m_in"),
            edge("m_in", "out", "find", "in"),
            edge("find", "out", "old", "in"),
            edge("old", "yes", "m_out", "in"),
            edge("mine", "m_out", "act", "in"),
        ]);
        let saved = validate(wf).unwrap();
        let flat = saved.flatten().unwrap();
        assert_eq!(flat.nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["tick", "find", "old", "act"]);
        assert_eq!(flat.edges, vec![edge("tick", "out", "find", "in"), edge("find", "out", "old", "in"), edge("old", "yes", "act", "in")]);
    }

    #[test]
    fn settings_fall_back_to_defaults_and_stay_in_range() {
        let mut wf = flat();
        let s = node_mut(&mut wf, "every_5min");
        assert_eq!(s.every_sec(), 300.0);
        s.config.insert("every".into(), json!(0));
        s.config.insert("unknown".into(), json!(1));
        let g = node_mut(&mut wf, "github");
        assert!(g.flag("pr_ci"));
        g.config.insert("pr_ci".into(), json!(false));
        let wf = validate(wf).unwrap();
        let s = wf.node("every_5min").unwrap();
        assert_eq!((s.num("every"), s.config.contains_key("unknown")), (1.0, false));
        assert!(!wf.node("github").unwrap().flag("pr_ci"));
        assert_eq!(wf.node("settled").unwrap().choices("statuses"), vec!["needs_you", "blocked", "error"]);
        assert_eq!(wf.node("worker").unwrap().select("session"), SESSION_TASK);
        assert_eq!(wf.node("pusher").unwrap().select("session"), "new", "書いていなければ新しい会話");

        let mut wf = flat();
        node_mut(&mut wf, "retry").config.insert("op".into(), json!("explode"));
        assert!(validate(wf).unwrap_err().to_string().contains("選べる値ではありません"));
    }

    #[test]
    fn rules_must_fit_the_items_that_reach_the_condition() {
        // チケットに GitHub の変化の項目は使えない
        let mut wf = flat();
        wf.nodes.push(filter("f", json!([rule("change", "in", json!(["ci_failed"]))])));
        wf.edges.push(Edge { from: "settled".into(), port: "out".into(), to: "f".into(), to_port: "in".into() });
        assert!(validate(wf.clone()).unwrap_err().to_string().contains("GitHub の変化の項目なので"));
        // GitHub の変化には、その変化を扱うチケットの項目が使える
        let mut wf = flat();
        wf.nodes.push(filter("f", json!([rule("pushes", "lt", json!(2))])));
        wf.edges.push(Edge { from: "github".into(), port: "out".into(), to: "f".into(), to_port: "in".into() });
        validate(wf.clone()).unwrap();
        // 全体の値（使用率）はどこでも使える
        node_mut(&mut wf, "f").config = cfg(json!({ "rules": [rule("rate", "lt", json!(90))] }));
        validate(wf.clone()).unwrap();
        // 比べ方は型に合うものだけ
        node_mut(&mut wf, "f").config = cfg(json!({ "rules": [rule("rate", "contains", json!("x"))] }));
        assert!(validate(wf.clone()).unwrap_err().to_string().contains("比べ方"));
        // エラーの値はエラーの出来事の後ろだけ。レビューの結論はレビューが終わった出来事の後ろだけ
        let mut wf = flat();
        node_mut(&mut wf, "pushable").config = cfg(json!({ "rules": [rule("transient", "is_true", Value::Null)] }));
        assert!(validate(wf).unwrap_err().to_string().contains("エラーで終わった」の後ろでだけ"));
        let mut wf = flat();
        node_mut(&mut wf, "fix_finished").config = cfg(json!({ "rules": [rule("verdict", "in", json!(["ok"]))] }));
        assert!(validate(wf).unwrap_err().to_string().contains("PR のレビューが終わった」の後ろでだけ"));
        // 遂行の条件は順番が来た時のチケットで確かめるので、チケットの項目と全体の値だけ。出来事の中身と GitHub の変化は、後ろにつないであっても使えない
        let gate = |from: &str, port: &str, rules: Value| {
            let mut wf = flat();
            wf.nodes.push(Node { id: "g".into(), kind: NodeKind::Gate, title: String::new(), enabled: true, x: 0.0, y: 0.0, config: cfg(json!({ "rules": rules })), parent: String::new() });
            wf.edges.push(Edge { from: from.into(), port: port.into(), to: "g".into(), to_port: "in".into() });
            validate(wf)
        };
        gate("run_error", "out", json!([rule("title", "contains", json!("急ぎ")), rule("rate", "lt", json!(80))])).unwrap();
        assert!(gate("run_error", "out", json!([rule("transient", "is_true", Value::Null)])).unwrap_err().to_string().contains("遂行の条件には使えません"));
        assert!(gate("github", "out", json!([rule("has_task", "is_true", Value::Null)])).unwrap_err().to_string().contains("遂行の条件には使えません"));
    }

    #[test]
    fn invalid_connections_and_loops_are_refused() {
        let mut wf = flat();
        wf.edges.push(Edge { from: "every_5min".into(), port: "out".into(), to: "worker".into(), to_port: "in".into() });
        assert!(validate(wf).unwrap_err().to_string().contains("チケットか GitHub の変化を受け取ります"));

        let mut wf = flat();
        wf.edges.push(Edge { from: "every_5min".into(), port: "out".into(), to: "pushable".into(), to_port: "in".into() });
        assert!(validate(wf).unwrap_err().to_string().contains("両方つながっています"));

        let mut wf = flat();
        wf.edges.push(Edge { from: "push_cap".into(), port: "yes".into(), to: "pushable".into(), to_port: "in".into() });
        assert!(validate(wf).unwrap_err().to_string().contains("輪になっています"));

        let mut wf = flat();
        wf.edges.push(Edge { from: "pusher".into(), port: "out".into(), to: "hand_off".into(), to_port: "in".into() });
        assert!(validate(wf).unwrap_err().to_string().contains("出口「out」はありません"));

        let mut wf = flat();
        wf.edges.push(Edge { from: "github".into(), port: "out".into(), to: "every_5min".into(), to_port: "in".into() });
        assert!(validate(wf).unwrap_err().to_string().contains("きっかけなので"));

        let mut wf = flat();
        wf.edges.push(Edge { from: "settled".into(), port: "out".into(), to: "github".into(), to_port: "in".into() });
        assert!(validate(wf).unwrap_err().to_string().contains("チケットの出来事の後ろにはつなげません"));

        let mut wf = flat();
        wf.nodes[1].id = "every_5min".into();
        assert!(validate(wf).unwrap_err().to_string().contains("重なっています"));
    }

    #[test]
    fn next_follows_the_port_and_skips_disabled_nodes() {
        let mut wf = flat();
        let next: Vec<&str> = wf.next("every_5min", "out").map(|(n, _)| n.id.as_str()).collect();
        assert_eq!(next, vec!["github", "blocked"]);
        node_mut(&mut wf, "blocked").enabled = false;
        assert_eq!(wf.next("every_5min", "out").count(), 1);
        assert_eq!(wf.next("push_cap", "no").map(|(n, _)| n.id.as_str()).collect::<Vec<_>>(), vec!["hand_off"]);
    }

    #[test]
    fn editing_one_node_changes_only_what_was_given() {
        let wf = default_workflow();
        let edited = edit_node(wf.clone(), "pr_loop", Some(false), None).unwrap();
        assert!(!edited.node("pr_loop").unwrap().enabled);
        let rest = |wf: &Workflow| wf.nodes.iter().filter(|n| n.id != "pr_loop").cloned().collect::<Vec<_>>();
        assert_eq!((rest(&edited), &edited.edges), (rest(&wf), &wf.edges), "ほかのノードと線は触らない");
        assert_eq!(validate(edited.clone()).unwrap(), edited);

        // 設定は渡したキーだけ上書きし、ほかのキーと有効・無効は残す
        let before = wf.node("every_5min").unwrap().clone();
        let edited = edit_node(wf.clone(), "every_5min", None, Some(cfg(json!({ "every": 10 })))).unwrap();
        let after = edited.node("every_5min").unwrap();
        assert_eq!((after.num("every"), after.select("unit"), after.enabled), (10.0, before.select("unit"), before.enabled));
        assert_eq!(after.config.iter().filter(|(k, _)| *k != "every").collect::<Vec<_>>(), before.config.iter().filter(|(k, _)| *k != "every").collect::<Vec<_>>());

        assert!(edit_node(wf.clone(), "nowhere", Some(false), None).unwrap_err().to_string().contains("ノード nowhere は図にありません"));
        let err = edit_node(wf.clone(), "every_5min", None, Some(cfg(json!({ "interval": 10 })))).unwrap_err().to_string();
        assert!(err.contains("設定「interval」はありません") && err.contains("every"), "{err}");
        // 複数選ぶ設定に、綴りの違う値や配列でない値を渡しても、今の一覧を黙って減らさない
        for tools in [json!(["get_task", "get_tasks"]), json!("get_task")] {
            let err = edit_node(wf.clone(), "pusher", None, Some(cfg(json!({ "tools": tools })))).unwrap_err().to_string();
            assert!(err.contains("選べる値の配列にしてください") && err.contains("get_task"), "{err}");
        }
        let picked = edit_node(wf.clone(), "pusher", None, Some(cfg(json!({ "tools": ["get_task"] })))).unwrap();
        assert_eq!(validate(picked).unwrap().node("pusher").unwrap().choices("tools"), ["get_task"]);
        // ほかの値が決まりに合うかは、保存の時の validate が確かめる
        let bad = edit_node(wf, "every_5min", None, Some(cfg(json!({ "unit": "week" })))).unwrap();
        assert!(validate(bad).unwrap_err().to_string().contains("選べる値ではありません"));
    }

    #[test]
    fn the_assistant_reads_the_whole_graph_briefly_and_one_level_in_full() {
        let mut wf = default_workflow();
        node_mut(&mut wf, "pr_loop").enabled = false;
        let list = overview(&wf);
        assert_eq!(list.len(), wf.nodes.len());
        let of = |id: &str| list.iter().find(|n| n["id"] == id).unwrap();
        assert_eq!(of("pr_loop"), &json!({ "id": "pr_loop", "name": "PR レビューを回す", "kind": "function", "parent": "organize", "enabled": false }));
        assert_eq!((&of("collect")["parent"], &of("collect")["enabled"]), (&json!(""), &json!(true)));
        assert!(serde_json::to_string(&list).unwrap().len() < 12_000, "見取り図に、長い指示文を入れない");

        // 階層を選ぶと、すぐ中のノード（設定値つき）と、その間の線
        let top = level_view(&wf, "").unwrap();
        let ids = |v: &Value| v["nodes"].as_array().unwrap().iter().map(|n| n["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(ids(&top), vec!["every_5min", "collect", "organize", "execute"]);
        assert_eq!(top["nodes"][0]["config"], json!({ "every": 5.0, "unit": "min", "note": "" }));
        assert_eq!(top["edges"].as_array().unwrap().len(), 5);
        assert_eq!(top["edges"][0], json!({ "from": "every_5min", "port": "out", "to": "collect", "toPort": "c_tick" }));
        let pushing = level_view(&wf, "pushing").unwrap();
        assert_eq!(ids(&pushing), vec!["p_changes", "p_tasks", "dev_change", "is_dev", "dev_pusher", "pusher"]);
        assert_eq!(pushing["nodes"][5]["config"]["system"], json!(crate::prompts::default_pusher()), "指示文は全文（書き換える時に要る）");
        assert_eq!(pushing["edges"].as_array().unwrap().len(), 6);
        for bad in ["nowhere", "pusher"] {
            assert!(level_view(&wf, bad).unwrap_err().to_string().contains(&format!("ファンクション {bad} は図にありません")));
        }
        // 保存していない設定も、既定の値で見える
        let mut tick = part("tick", NodeKind::Schedule, "");
        assert_eq!(node_view(&tick)["config"], json!({ "every": 5.0, "unit": "min", "note": "" }));
        tick.config.insert("every".into(), json!(15));
        assert_eq!(node_view(&tick)["config"]["every"], json!(15.0));
    }

    fn new_node(name: &str, kind: &str, parent: &str, config: Value) -> NewNode {
        NewNode { name: name.into(), kind: kind.into(), title: String::new(), parent: parent.into(), config: Some(cfg(config)) }
    }

    fn link(from: &str, port: &str, to: &str, to_port: &str) -> Link {
        Link { from: from.into(), port: port.into(), to: to.into(), to_port: to_port.into() }
    }

    fn overlaps(wf: &Workflow, a: &Node, b: &Node) -> bool {
        a.parent == b.parent && (a.x - b.x).abs() < NODE_W && a.y < b.y + wf.height(b) && b.y < a.y + wf.height(a)
    }

    #[test]
    fn the_graph_edit_adds_nodes_and_edges_and_leaves_the_rest() {
        // 止まった仕事: 動きが3日ないチケットを見つけて人に回す流れを、今ある「人に回す」の前に足す
        let wf = default_workflow();
        let edit = GraphEdit {
            add_nodes: vec![
                new_node("tick", "schedule", "stopped", json!({ "every": 60 })),
                new_node("find", "find_tasks", "stopped", json!({ "statuses": ["blocked"] })),
                NewNode { title: "3日動いていない？".into(), ..new_node("old", "filter", "stopped", json!({ "rules": [rule("idle_min", "gt", json!(4320))] })) },
            ],
            add_edges: vec![link("tick", "out", "find", "in"), link("find", "out", "old", "in"), link("old", "yes", "hand_off", "in")],
            ..Default::default()
        };
        let done = edit_graph(wf.clone(), edit).unwrap();
        assert_eq!(done.added, vec![("tick".to_string(), "schedule_1".to_string()), ("find".into(), "find_tasks_1".into()), ("old".into(), "filter_1".into())]);
        assert!(done.removed.is_empty());
        let after = validate(done.workflow.clone()).unwrap();
        assert_eq!(after, done.workflow, "そのまま保存できる図");
        assert_eq!((&after.nodes[..wf.nodes.len()], &after.edges[..wf.edges.len()]), (&wf.nodes[..], &wf.edges[..]), "今あるノードと線は変わらない");
        let old = after.node("filter_1").unwrap();
        assert_eq!((old.title.as_str(), old.parent.as_str(), old.enabled, old.rules().len()), ("3日動いていない？", "stopped", true, 1));
        assert_eq!(after.node("schedule_1").unwrap().num("every"), 60.0);
        assert_eq!(after.edges[wf.edges.len()..], [edge("schedule_1", "out", "find_tasks_1", "in"), edge("find_tasks_1", "out", "filter_1", "in"), edge("filter_1", "yes", "hand_off", "in")]);
        assert_eq!(after.flatten().unwrap().next("filter_1", "yes").map(|(n, _)| n.id.as_str()).collect::<Vec<_>>(), vec!["hand_off"]);

        // 同じ種類をもう1つ足すと、次の番号になる
        let again = edit_graph(after, GraphEdit { add_nodes: vec![new_node("", "filter", "stopped", json!({}))], ..Default::default() }).unwrap();
        assert_eq!(again.added, vec![(String::new(), "filter_2".to_string())]);
    }

    #[test]
    fn added_nodes_sit_on_the_grid_without_covering_anything() {
        // ノードの多い階層・高さの違うノードが不揃いに並ぶ階層・最上位・空のファンクション
        let mut wf = default_workflow();
        for parent in ["organize", "collect", "review_result", "", "idle"] {
            let add = (0..6).map(|_| new_node("", "filter", parent, json!({}))).collect();
            wf = edit_graph(wf, GraphEdit { add_nodes: add, ..Default::default() }).unwrap().workflow;
        }
        let done = edit_graph(wf, GraphEdit { add_nodes: vec![new_node("f", "function", "", json!({})), new_node("", "fn_input", "f", json!({})), new_node("", "agent", "f", json!({})), new_node("", "agent", "f", json!({})), new_node("", "agent", "f", json!({})), new_node("", "agent", "f", json!({}))], ..Default::default() }).unwrap();
        let wf = validate(done.workflow).unwrap();
        for (i, a) in wf.nodes.iter().enumerate() {
            for b in &wf.nodes[i + 1..] {
                assert!(!overlaps(&wf, a, b), "{} と {} が重なっている", a.id, b.id);
            }
        }
        let default_ids: BTreeSet<String> = default_workflow().nodes.into_iter().map(|n| n.id).collect();
        for n in wf.nodes.iter().filter(|n| !default_ids.contains(&n.id)) {
            assert!(SLOT_X.contains(&n.x) && (n.y - SLOT_Y) % SLOT_ROW == 0.0, "{}: 列と行の間隔に合う位置 ({}, {})", n.id, n.x, n.y);
        }
        // 空のファンクションの中は左上から右へ、行が埋まったら下の行へ
        let at = |id: &str| wf.node(id).map(|n| (n.x, n.y)).unwrap();
        assert_eq!((at("fn_input_1"), at("agent_1")), ((SLOT_X[0], SLOT_Y), (SLOT_X[1], SLOT_Y)));
        assert_eq!((at("agent_3"), at("agent_4")), ((SLOT_X[3], SLOT_Y), (SLOT_X[0], SLOT_Y + SLOT_ROW)));
    }

    #[test]
    fn a_new_function_is_wired_through_the_ports_added_with_it() {
        // 最上位: 収集の「変化が無かった」→ [新しいファンクション: 入口 → 数える → AI エージェント]
        let edit = GraphEdit {
            add_nodes: vec![
                NewNode { title: "静かな時のまとめ".into(), ..new_node("digest", "function", "", json!({})) },
                new_node("d_in", "fn_input", "digest", json!({})),
                new_node("count", "counter", "digest", json!({ "times": 3 })),
                new_node("writer", "agent", "digest", json!({ "prompt": "今日進んだ注文の作業をまとめてください。" })),
            ],
            add_edges: vec![link("collect", "c_none", "digest", "d_in"), link("d_in", "out", "count", "in"), link("count", "reached", "writer", "in")],
            ..Default::default()
        };
        let done = edit_graph(default_workflow(), edit).unwrap();
        let wf = validate(done.workflow).unwrap();
        assert_eq!(done.added.iter().map(|(_, id)| id.as_str()).collect::<Vec<_>>(), vec!["function_1", "fn_input_1", "counter_1", "agent_1"]);
        assert_eq!(wf.node("counter_1").unwrap().parent, "function_1");
        assert!(wf.edges.contains(&edge("collect", "c_none", "function_1", "fn_input_1")), "入口の名前は、中に足した「入口」の id");
        let flat = wf.flatten().unwrap();
        assert!(flat.next("github", "none").any(|(n, p)| n.id == "counter_1" && p == "in"));
        assert_eq!(flat.next("counter_1", "reached").map(|(n, _)| n.id.as_str()).collect::<Vec<_>>(), vec!["agent_1"]);
    }

    #[test]
    fn the_graph_edit_removes_nodes_with_what_hangs_on_them() {
        let wf = default_workflow();
        // 線だけ消す
        let done = edit_graph(wf.clone(), GraphEdit { remove_edges: vec![link("requested", "out", "collector", "in")], ..Default::default() }).unwrap();
        assert_eq!((done.workflow.edges.len(), &done.workflow.nodes), (wf.edges.len() - 1, &wf.nodes));
        assert!(!done.workflow.edges.contains(&edge("requested", "out", "collector", "in")));
        // ファンクションを消すと、中のノード（入れ子も）と、つながる線も消える
        let done = edit_graph(wf.clone(), GraphEdit { remove_nodes: vec!["pr_loop".into(), "review".into()], ..Default::default() }).unwrap();
        let after = validate(done.workflow).unwrap();
        for id in ["pr_loop", "pr_in", "pr_changes", "review", "review_result", "fix", "fix_result", "recheck"] {
            assert!(done.removed.iter().any(|r| r == id) && after.node(id).is_none(), "{id}");
        }
        assert!(after.edges.iter().all(|e| e.from != "pr_loop" && e.to != "pr_loop"));
        assert!(after.node("route_changes").is_some() && after.edges.contains(&edge("o_changes", "out", "route_changes", "rc_in")));
        // ファンクションの出口を消すと、外でその出口につないだ線も消える
        let done = edit_graph(wf.clone(), GraphEdit { remove_nodes: vec!["c_none".into()], ..Default::default() }).unwrap();
        let after = validate(done.workflow).unwrap();
        assert_eq!(done.removed, vec!["c_none"]);
        assert!(!after.edges.iter().any(|e| e.port == "c_none" || e.to == "c_none"));
        // 置き換え: 消して、同じ種類を足す。消したノードの id は振り直さない
        let edit = GraphEdit {
            remove_nodes: vec!["quiet".into()],
            add_nodes: vec![new_node("c", "counter", "idle", json!({ "times": 6 }))],
            add_edges: vec![link("i_none", "out", "c", "in"), link("i_reset", "out", "c", "reset"), link("c", "reached", "rethink", "in")],
            ..Default::default()
        };
        let done = edit_graph(wf.clone(), edit).unwrap();
        let after = validate(done.workflow).unwrap();
        assert_eq!((done.added[0].1.as_str(), done.removed), ("counter_1", vec!["quiet".to_string()]));
        let (was, now) = (wf.node("quiet").unwrap(), after.node("counter_1").unwrap());
        assert_eq!((now.x, now.y), (SLOT_X[1], SLOT_Y), "空いた所に置く");
        assert!(was.x == now.x && (was.y - now.y).abs() < NODE_H, "消したノードのあった所");
    }

    #[test]
    fn a_graph_edit_that_cannot_be_saved_is_refused() {
        let refused = |edit: GraphEdit| match edit_graph(default_workflow(), edit) {
            Ok(done) => validate(done.workflow).unwrap_err().to_string(),
            Err(e) => e.to_string(),
        };
        let add = |kind: &str, edges: Vec<Link>| GraphEdit { add_nodes: vec![new_node("a", kind, "stopped", json!({}))], add_edges: edges, ..Default::default() };
        let err = refused(add("mailer", vec![]));
        assert!(err.contains("部品の種類 mailer はありません") && err.contains("schedule / event / find_tasks"), "{err}");
        assert!(refused(add("filter", vec![link("push_cap", "maybe", "a", "in")])).contains("出口「maybe」はありません"));
        assert!(refused(add("filter", vec![link("push_cap", "no", "a", "side")])).contains("入口「side」はありません"));
        assert!(refused(add("filter", vec![link("nowhere", "out", "a", "in")])).contains("線の端のノードがありません"));
        assert!(refused(add("filter", vec![link("github", "out", "a", "in")])).contains("別のファンクションの中にある"));
        assert!(refused(add("schedule", vec![link("push_cap", "no", "a", "in")])).contains("きっかけなので"));
        assert!(refused(add("filter", vec![link("push_cap", "no", "a", "in"), link("a", "yes", "pushable", "in")])).contains("輪になっています"));
        assert!(refused(GraphEdit { add_nodes: vec![new_node("", "filter", "nowhere", json!({}))], ..Default::default() }).contains("ファンクションがありません"));
        assert!(refused(GraphEdit { add_nodes: vec![new_node("", "fn_input", "", json!({}))], ..Default::default() }).contains("ファンクションの中にだけ置けます"));
        assert!(refused(GraphEdit { add_nodes: vec![new_node("", "schedule", "", json!({ "interval": 5 }))], ..Default::default() }).contains("設定「interval」はありません"));
        assert!(refused(GraphEdit { add_nodes: vec![new_node("", "schedule", "", json!({ "unit": "week" }))], ..Default::default() }).contains("選べる値ではありません"));
        // 複数選ぶ設定は、選べない値が混ざった一覧も、配列でない値も断る（空の一覧で保存すると、絞らずに全部を流す）
        let finds = |statuses: Value| GraphEdit { add_nodes: vec![new_node("", "find_tasks", "", json!({ "statuses": statuses }))], ..Default::default() };
        let err = refused(finds(json!(["blocked", "done"])));
        assert!(err.contains("「状態」は、選べる値の配列にしてください") && err.contains("todo / running / needs_you / blocked"), "{err}");
        assert!(refused(finds(json!("blocked"))).contains("選べる値の配列にしてください"));
        assert!(refused(GraphEdit { remove_nodes: vec!["nowhere".into()], ..Default::default() }).contains("ノード nowhere は図にありません"));
        assert!(refused(GraphEdit { remove_edges: vec![link("requested", "out", "github", "in")], ..Default::default() }).contains("消す線がありません"));
        assert!(refused(GraphEdit::default()).contains("足す物も消す物もありません"));
        // 仮の名前は、ノードの id と取り違えない物だけ
        let named = |names: [&str; 2]| GraphEdit { add_nodes: names.iter().map(|n| new_node(n, "filter", "", json!({}))).collect(), ..Default::default() };
        assert!(refused(named(["a", "a"])).contains("ref「a」が2つあります"));
        assert!(refused(named(["pusher", "b"])).contains("ref「pusher」は、ノードの id と同じです"));
        assert!(refused(named(["filter_2", "b"])).contains("ref「filter_2」は、ノードの id と同じです"));
    }

    #[test]
    fn the_graph_edit_reads_the_arguments_the_assistant_writes() {
        // 読む時の名前（toPort）でも、道具の引数の名前（to_port）でも書ける。入口を省くと in
        let edit: GraphEdit = serde_json::from_value(json!({
            "add_nodes": [{ "ref": "a", "kind": "filter", "parent": "stopped" }],
            "add_edges": [{ "from": "push_cap", "port": "no", "to": "a" }],
            "remove_edges": [{ "from": "i_reset", "port": "out", "to": "quiet", "toPort": "reset" }, { "from": "i_none", "port": "out", "to": "quiet", "to_port": "in" }],
        }))
        .unwrap();
        let done = edit_graph(default_workflow(), edit).unwrap();
        assert!(done.workflow.edges.contains(&edge("push_cap", "no", "filter_1", "in")));
        assert!(!done.workflow.edges.iter().any(|e| e.to == "quiet"));
    }

    /// 画面のモック（src/api/workflowFixture.json）は、ここの決まりと既定の図の書き出し。
    /// 決まりを変えたら BELPH_WRITE_FIXTURE=1 cargo test workflow で書き直す
    #[test]
    fn the_screen_fixture_matches_the_catalog_and_the_default_workflow() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/api/workflowFixture.json");
        let want = serde_json::to_string_pretty(&json!({ "catalog": catalog(&crate::phases::default_rules()), "defaultWorkflow": default_workflow() })).unwrap() + "\n";
        if std::env::var("BELPH_WRITE_FIXTURE").is_ok() {
            std::fs::write(&path, &want).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n"), want, "BELPH_WRITE_FIXTURE=1 cargo test workflow で書き直す");
    }
}
