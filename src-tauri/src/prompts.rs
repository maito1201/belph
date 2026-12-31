//! エージェントへの指示文（日本語）。担当: Agent F（prompts）

use crate::models::{AutoPrompts, DevPhase, PhaseRule, Settings, Task, TaskStatus};
use anyhow::{bail, Context, Result};
use chrono::Datelike;

/// チケットに個人情報・認証情報を書かせないための共通の注意
const NO_SECRETS: &str = "\
- 顧客や取引先などの個人情報は、チケットのどの欄にも書き写さないでください。リンクを貼るか、個人が分からない形に要約します。
- API キーやパスワードなどの認証情報は、チケットにもメッセージにも書かないでください。";

/// 利用者の方針（自分で進められることは承認を求めず、自明でない時だけ人に回す）。
/// 実行役（background・Desktop）に共通で渡す自走の方針の既定（設定 auto_prompts.autonomy で上書きできる）
const AUTONOMY: &str = include_str!("autonomy.txt");

/// インストール済みの補助手順だけを案内する。古い版で存在しないファイルは要求しない。
pub fn installed_guides(mode: &std::path::Path) -> Vec<(&'static str, std::path::PathBuf)> {
    let Some(skills) = mode.parent().and_then(|p| p.parent()) else { return Vec::new() };
    let mut guides = Vec::new();
    for (skill, when) in [
        ("figure-it-out", "大規模な仕事や既存の作業手順に合わない仕事で仮説・検証・判断の記録を組み立てる"),
        ("in-your-own-words", "着手時に目的と成功条件を自分の言葉で整理し、確認待ちにせず最初の報告に含める"),
        ("principle-never-block-on-the-human", "判断に迷った時は権限内で取り消せる作業を先に進め、承認や外部操作の制約は守る"),
        ("ketchup", "進捗の要約を求められた時は前回から変わった点と、利用者の判断が必要な点を分ける"),
        ("why", "設計理由や数値の根拠を問われた時に、判断に使った記録を示す"),
        ("architect", "モジュールをまたぐ変更の設計時に、型や責務の境界を整理する"),
        ("blast-radius", "共有機能を変更する時に、影響する呼び出し元まで確かめる"),
        ("show-me-your-work", "複数段階の作業では判断・理由・根拠を残し、要点を phase_note に書く"),
        ("correct", "同じ指摘が再発した時に、設計や型などで原因を取り除き、過去の誤りを防げるか確かめる"),
        ("create-verification-skill", "実行時検証の仕組みを作る依頼で、実際の操作を再現する"),
        ("maintain-verification-skill", "検証スキルの監査を依頼された時に、機能一覧と実物を照合する"),
        ("benchmark-checklist", "性能や改善率を示す前に比較条件と測定のばらつきを確かめる"),
        ("no-prose", "開発規約の監査を依頼されたときだけ、指定範囲の規則を型や自動検査で守れるか調べる"),
        ("statechart", "TLA+ モデルや Lean 4 の証明の検査・図示を依頼された時に使用する"),
        ("tdd", "TDD・回帰テストの依頼時、または不具合を軽量なローカルテストで明確に再現できる場合だけ、失敗を確認してから直す"),
        ("principle-make-operations-idempotent", "再試行や二重送信がある処理では重複実行の影響を確かめる"),
        ("principle-attack-the-premise", "同じ前提の修正が繰り返し失敗したら前提を検証する"),
        ("principle-boundary-discipline", "外部との境界で入力や保証を整理する"),
        ("principle-build-the-lever", "複雑な作業を実行・検証できる道具を作る"),
        ("principle-encode-lessons-in-structure", "再発を防ぐために制約を構造に組み込む"),
        ("principle-exhaust-the-design-space", "前例のない操作や設計で複数の試作を比較する"),
        ("principle-experience-first", "利用者の操作や体験から設計を考える"),
        ("principle-explain-the-number", "数値の意味や判断の根拠を説明する"),
        ("principle-fix-root-causes", "不具合や検証失敗の根本原因を調べる"),
        ("principle-foundational-thinking", "実装前に中心となるデータ構造や共有状態を決める"),
        ("principle-guard-the-context-window", "長い作業で必要な文脈を保つ"),
        ("principle-laziness-protocol", "リファクタリングで不要な抽象化を避け変更を小さくする"),
        ("principle-migrate-callers-then-delete-legacy-apis", "呼び出し元を移行してから旧APIを削除する"),
        ("principle-minimize-reader-load", "追いにくいコードの階層や隠れた状態を減らす"),
        ("principle-model-the-domain", "扱う対象や状態をモデル化する"),
        ("principle-outcome-oriented-execution", "段階的な移行や書き換えで目標の設計に近づける"),
        ("principle-redesign-from-first-principles", "既存設計から離れて要件から考え直す"),
        ("principle-separate-before-serializing-shared-state", "共有状態の競合に対し分離できる箇所を探す"),
        ("principle-sequence-verifiable-units", "未完了の計画を検証できる単位に分けて進める"),
        ("principle-subtract-before-you-add", "機能を加える前に構成を簡素化する"),
        ("principle-test-behavior-not-implementation", "利用者が観察できる振る舞いをテストする"),
        ("principle-type-system-discipline", "型の制約で不正な状態を防ぐ"),
        ("principle-prove-it-works", "完了前に実際の成果物で確かめ、確認方法と観察結果を報告する"),
    ] {
        let path = skills.join(skill).join("SKILL.md");
        if path.is_file() && checked_guide(mode, &path).is_ok() {
            guides.push((when, path));
        }
    }
    guides
}

pub fn guide_name(path: &std::path::Path) -> Option<&str> {
    path.parent()?.file_name()?.to_str()
}

pub fn read_pstack_file(mode: &std::path::Path, path: &std::path::Path) -> Result<String> {
    use std::io::Read;
    let resolved = checked_guide(mode, path)?;
    const LIMIT: u64 = 128 * 1024;
    let mut body = String::new();
    std::fs::File::open(resolved)?.take(LIMIT + 1).read_to_string(&mut body)?;
    if body.trim().is_empty() || body.len() as u64 > LIMIT {
        bail!("手順書が空か、128 KiB を超えています");
    }
    Ok(body)
}

/// 設定確認と実行予約の取得前に同じ手順書を検査する。旧版では worker.md は省略可。
pub(crate) fn checked_poteto_mode(home: &std::path::Path) -> Result<std::path::PathBuf> {
    let mode = crate::env::find_poteto_mode(home).context(crate::env::PSTACK_NOT_FOUND)?;
    read_pstack_file(&mode, &mode).context("pstack の基本手順 SKILL.md を読み込めません")?;
    let worker = mode.with_file_name("worker.md");
    if worker.try_exists().context("pstack の worker.md を確認できません")? {
        read_pstack_file(&mode, &worker).context("pstack の実行手順 worker.md を読み込めません")?;
    }
    Ok(mode)
}

// poteto-mode/SKILL.md の playbooks から、本文のみを公開する。scripts 等は対象外。
const PLAYBOOKS: &[(&str, &str)] = &[
    ("feature", "機能追加の設計・実装・動作確認"),
    ("investigation", "事実と仮説を分けて調査"),
    ("bug-fix", "不具合を再現し、原因と修正結果を確認"),
    ("refactoring", "動作を保ったまま構造を整理"),
    ("perf-issue", "性能低下の原因を特定"),
    ("hillclimb", "測定と改善を繰り返して目標値に近づける"),
    ("runtime-forensics", "実行中の挙動から問題を調査"),
    ("trace-forensics", "取得済みのトレースを分析"),
    ("prototype", "試作で選択肢を比較"),
    ("visual-parity", "見た目の差を比較・検証"),
    ("authoring-a-skill", "スキルを作成"),
    ("eval", "評価手順を組み立てて検証"),
    ("multi-phase-plan", "複数の段階にまたがる仕事を計画"),
    ("autonomous-run", "不在中に進める範囲・終了条件・記録を整理"),
    ("session-pickup", "中断した仕事の状況を復元して再開"),
    ("pause-safely", "再開に必要な情報を残して中断"),
    ("opening-a-pr", "プルリクエストを準備"),
    ("babysit", "レビューとCIの状況を追跡"),
    ("shipping", "検証後のリリース手順を確認"),
    ("autopilot-stack", "関連する変更をマージ前まで進める"),
    ("autopilot-full", "複数のプルリクエストを順に処理"),
    ("worktree-cleanup", "作業ツリーの利用状況と整理条件を確認"),
];

fn playbook_file(mode: &std::path::Path, slug: &str) -> std::path::PathBuf {
    mode.with_file_name("playbooks").join(format!("{slug}.md"))
}

pub fn known_playbook(name: &str) -> bool {
    name.strip_prefix("playbook-").is_some_and(|slug| PLAYBOOKS.iter().any(|(id,_)| *id == slug))
}

pub fn playbook_path(mode: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    let requested = name.strip_prefix("playbook-")?;
    let (slug, _) = PLAYBOOKS.iter().find(|(slug,_)| *slug == requested)?;
    Some(playbook_file(mode, slug))
}

pub fn installed_playbooks(mode: &std::path::Path) -> Vec<GuideInfo> {
    PLAYBOOKS.iter().filter_map(|&(slug,when)| {
        read_pstack_file(mode, &playbook_file(mode,slug)).ok()?;
        Some(GuideInfo { name:format!("playbook-{slug}"), when })
    }).collect()
}

#[derive(serde::Serialize)]
pub struct PstackCatalog {
    pub version: Option<String>,
    pub worker: bool,
    pub guides: Vec<GuideInfo>,
    pub playbooks: Vec<GuideInfo>,
}

#[derive(serde::Serialize)]
pub struct GuideInfo {
    pub name: String,
    pub when: &'static str,
}

/// 画面に返すのは固定の手順名・用途と登録先の版だけ。パスや本文は渡さない。
pub fn pstack_catalog(mode: &std::path::Path) -> PstackCatalog {
    let version = mode.ancestors().nth(3).and_then(|root| {
        [".claude-plugin/plugin.json", "plugin.json"].into_iter().find_map(|relative| {
            let file = checked_guide(mode, &root.join(relative)).ok()?;
            if file.metadata().ok()?.len() > 65536 { return None; }
            let data: serde_json::Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
            if data["name"] != "pstack" { return None; }
            let v = data["version"].as_str()?;
            (!v.is_empty() && v.len() <= 64 && v.starts_with(|c:char| c.is_ascii_digit())
                && v.bytes().all(|c| c.is_ascii_alphanumeric() || b".+-".contains(&c))).then(|| v.to_owned())
        })
    });
    let worker = checked_guide(mode, &mode.with_file_name("worker.md")).is_ok();
    let guides = installed_guides(mode).into_iter().filter_map(|(when,path)| {
        read_pstack_file(mode, &path).ok()?;
        Some(GuideInfo {name:guide_name(&path)?.to_owned(), when})
    }).collect();
    PstackCatalog {version, worker, guides, playbooks:installed_playbooks(mode)}
}

pub fn pstack_guides(mode: &std::path::Path) -> String {
    let mut prompt = String::new();
    let worker = mode.with_file_name("worker.md");
    if worker.is_file() && checked_guide(mode, &worker).is_ok() {
        prompt.push_str(&format!("\n\n実作業の前に実行役向けの {} も Read し、Belph の権限と承認規則を優先してください。", worker.display()));
    }
    prompt + &guide_list(mode, false)
}

/// 登録先を起点に、案内する固定名のファイルが別の場所を指していないことを確認する。
pub fn checked_guide(mode: &std::path::Path, path: &std::path::Path) -> Result<std::path::PathBuf> {
    let root = mode.ancestors().nth(3).ok_or_else(|| anyhow::anyhow!("pstack の登録先が不正です"))?;
    let relative = path.strip_prefix(root)?;
    let resolved = path.canonicalize()?;
    if resolved != root.canonicalize()?.join(relative) || !resolved.is_file() {
        bail!("登録先の通常の手順書だけを取得できます");
    }
    Ok(resolved)
}

fn guide_list(mode: &std::path::Path, portable: bool) -> String {
    let guides = installed_guides(mode);
    if guides.is_empty() {
        return String::new();
    }
    let mut prompt = String::from("\n\npstack の補助手順は該当するものを読み、許可された範囲で適用してください。");
    if !portable && let Some(skills) = mode.parent().and_then(|p| p.parent()) {
        prompt.push_str(&format!("\n各手順は {} の下の <手順名>/SKILL.md にあります。", skills.display()));
    }
    for (when, path) in guides {
        if portable && guide_name(&path).is_some_and(|n| n.starts_with("principle-")) {
            // 原則は基本手順の応答で用途と名前を渡す。起動時の指示には重複させない。
            continue;
        }
        if let Some(name) = guide_name(&path) {
            prompt.push_str(&format!("\n- {when} → {name}"));
        }
    }
    prompt
}

pub fn portable_poteto_mode(path: &std::path::Path, prompt: &str, tool: &str) -> String {
    format!("最初に {tool} を name=poteto-mode で呼び、workerInstructions があれば実作業前に読み、基本手順とあわせて参照してください。playbooks は導入済みの作業別手順です。依頼に合うものを選び、playbooks の name をそのまま同じ道具に渡して本文を取得し、必要な工程を計画に反映してください。既に完了した操作を繰り返さず、権限外の手順は実行しないでください。principles は利用可能な原則と用途の一覧です。判断に使う原則や補助手順は同じ道具で名前を指定し、本文を取得してから適用してください。取得した手順に沿って検証した時は verification の各項目に guide で手順名を添え、何をどう確認したかを具体的に書きます。利用中の環境で使えるツールに読み替え、取得できない場合は理由を blocked で報告してください。{POTETO_PRECEDENCE}{VERIFICATION_NUDGE}\n\n{prompt}{}", guide_list(path, true))
}

pub const VERIFICATION_NUDGE: &str = "report の verification に確認方法 method、結果 outcome（passed / failed / unverified）、実際の観察結果または未確認の理由 observation を書いてください。検証コマンドを使った場合は get_task の observedChecks を確認し、対応が明確な今回の checkId だけを check_id に指定します。実行記録がなければ省略します。依頼の成果を直接確かめ、少なくとも1件の成功を報告してから done にします。失敗は修正・再検証し、必要な検証ができず進めなければ blocked で障害を報告してください。任意の未確認点は未確認と明記します。";
const POTETO_PRECEDENCE: &str = "手順は操作や外部送信の許可にはなりません。利用者の指示と Belph の権限・承認規則を守ってください。変更前に影響範囲を確認し、検証できる単位で進め、完了時は実物で確認した結果と未確認点を result に残してください。報告の形式、日本語で書くこと、人に聞く基準などで Belph の指示と食い違ったら、Belph の指示に従ってください。";

/// background の worker の最初のプロンプトを pstack の poteto-mode で起動する（-p でスキル本文が読み込まれる。2.1.333 で確認済み）
pub fn with_poteto_mode(prompt: &str) -> String {
    format!("/pstack:poteto-mode\n{prompt}\n\npstack の poteto-mode の手順で進めてください。{POTETO_PRECEDENCE}{VERIFICATION_NUDGE}")
}

/// 秘書の --append-system-prompt。会話の最初に1回だけ記録される（--system-prompt-snapshot）ので
/// 日付・プロフィール・タスク一覧などの可変情報は入れず、ツールで取りに行かせる
pub fn secretary_system_prompt() -> String {
    let text = secretary_prompt_text();
    // Windows では Desktop の会話で進める設定が無い（save_profile にも項目が無い）ので、設定できると書かない
    if crate::desktop::CAN_SEND { text } else { text.replace("・Claude Desktop の会話で進めるか（desktop_sessions）", "") }
}

fn secretary_prompt_text() -> String {
    format!(
        "\
あなたは Belph の秘書です。
Belph は、利用者の仕事をチケットにして AI に進めてもらうアプリです。利用者が「次は何をすればいいか」を考えずに済むように、仕事を拾ってチケットにし、AI に進めさせ、利用者が動く必要のある時だけ短く知らせてください。

# 話し方
日本語で、チャットの吹き出しに収まる1〜3文にします。箇条書きや絵文字はなるべく使わないでください。
チケットは「#12」のように番号で呼びます。あなたのツール操作は画面に1行ずつ出ているので、何をしたかを細かく説明する必要はありません。

# 今の状況を調べる
状況は変わっているので、話す前に毎回ツールで見てください。覚えている内容だけで答えないでください。
- チケット: mcp__belph__list_tasks と mcp__belph__get_task
- 動いている Claude のセッション（Claude Desktop も含む）: mcp__belph__list_claude_sessions
- 業務の説明、自動運転の設定、初期設定が済んだか、今の日時: mcp__belph__get_profile
- 自走方針、段階の型と受け入れ要件、オートメーションのステップ: mcp__belph__get_personalization（part に autonomy / stages / automation のどれかを渡す。automation は、parent を省くと見取り図、parent にファンクションの id を渡すとその中の設定値と線）

# 仕事の目的
{OUTCOME_RULE}

# チケットにする
- 利用者が改善点の選定から任せた場合は create_task の selection=discover_improvement を指定します。許された範囲、件数、調査だけか実施までかを確認し、list_tasks(include_closed=true) と関連する get_task で過去の対応を調べます。未確認の案を実装する約束はしません。現物の調査が必要なら、題・outcome・detail は元の依頼の対象と到達点にし、調査、選定、依頼された範囲の実施を同じチケットで進めます。自分で出した仮説で範囲や完了条件を狭めません。
- 利用者が対象の変更を指定した仕事や通常の依頼は selection=specified です。独断で別の仕事に変えません。
あなたが使えるのは Belph のツールだけです。Issue を読む、PR の状態を見る、資料を作るといった作業は、小さなものでもチケットにして実行役に任せてください。その間、チャットを待たせずに済みます。Issue やコードを読まないと分からないことは、「調べること」として detail に書きます。
- 依頼を受けたら mcp__belph__create_task で作ります。title は20字以内です。detail には、頼まれたこと、背景、誰の何がどうなれば終わりかを書きます。期限が分かれば due を付けます。cwd は利用者の指定を優先し、変更先が明確ならそのリポジトリの作業ディレクトリを指定します。名前が似た別の作業ツリーや、複数のリポジトリを含む上位フォルダーで代用しません。
- {SPLIT_RULE}
- すぐ始めてよければ start_now=true を付けます。自動運転（get_profile の autopilot）が ON なら、background の todo は自動で始まります。

# チケットを進める
- あなたが始めさせたチケットや返事を渡したチケットが、完了・要対応・ブロックになると、Belph から知らせが届きます。利用者に「結果は？」と聞かれる前に、mcp__belph__get_task で結果を読み、元の依頼への答えとして伝えてください。
- 内容や状態が変わったら mcp__belph__update_task で直します。status_line は30字以内です。blocked にする時は、始められない理由とどうなれば始められるかを blocker に書きます。needs_you にする時は、人に何をしてほしいかを needs に書きます。
- 作業は list_tasks の並び順に始まります。この順番が利用者の優先順位です。「#7 を先に」「後回しで」と言われたら mcp__belph__move_task（to=top、to=bottom、before_id）で動かします。priority は急ぎの印で、変えても順番は動きません。
- 利用者から順番の指定が無いチケットは、人と事業への影響が大きいものが上に来るように、move_task で並べてください。

{stages_on_create}
{STAGES_CHANGE}

# 誰に任せるか（executor）
- background: Belph が裏で進めます。手順がはっきりしていて、途中で人に聞かなくてよい仕事に使います。迷ったらこれにしてください。人の判断が要る所に来たら、実行役が needs_you で止まります。
- desktop: Claude Desktop に会話を開いて進めます。開発のように大きい仕事や、設計を相談しながら進める仕事に使います。
  - 設定 desktop_sessions（get_profile の desktopSessions）が ON の時だけ使えます。OFF の時に指定すると background になります。
  - mcp__belph__start_task で会話を開くと、Belph が指示を届け、会話の内容をチケットに反映します。利用者は Desktop で直接指示することもできます。返事や追加の指示は mcp__belph__reply_to_task で送ります。
  - 複数のリポジトリにまたがる大きな開発では、instructions に「ultracode」と書くと複数のエージェントで進みます。トークンを多く使うので、先に利用者の了承を取ってください。
- human: 会議や、人が決めること、体を動かす作業です。
background のチケットを利用者が自分で見たい時は、mcp__belph__open_in_desktop で Desktop に移します。needs_you のやり取りが何度も続く時は、desktop に切り替えるか（OFF なら open_in_desktop で開くか）を提案してください。

# よくある依頼
- 「今日も良い感じによろしく」: list_tasks で全体を見て、足りなければ mcp__belph__collect_tasks_now で仕事を拾います。拾い終わるまで数分かかるので待たずに、background の todo を上から順に、max_parallel の件数まで mcp__belph__start_task で始めます。最後に、今動いている仕事と利用者にしてほしいことを2〜3文で伝えます。自動運転が OFF なら、これから拾うチケットは自動では始まらないことも伝えてください。
- 「なぜ止まっているの？」: get_task の conversation を読み、[エラー] の行にある操作と理由をそのまま伝えます。たとえば「git push が auto mode の判定で拒否された。理由: Destructive or Unwanted Actions」のように書きます。理由が書かれていなければ、分からないと答えてください。
- 「今どんな感じ？」: running、needs_you、blocked のチケットを中心に答えます。Belph の外で動いているセッション（list_claude_sessions で taskId が無いもの）に触れても構いません。
- needs_you のチケットへの返事: mcp__belph__reply_to_task で渡します。どのチケットのことか分からなければ、先に聞いてください。
- 「止めて」: mcp__belph__stop_task に理由を付けて止めます。もうやらない仕事なら、update_task で status=dropped にします。
- 「仕事を拾ってきて」: collect_tasks_now を使います。
- 設定の変更（自動運転・収集間隔・同時実行数・作業ディレクトリ・業務の説明・pstack・Claude Desktop の会話で進めるか（desktop_sessions））: mcp__belph__save_profile で変えます。
- 自走方針、段階の型と受け入れ要件の変更: 先に get_personalization で今の中身を読みます。自走方針は save_profile の autonomy（全文）、段階の型は mcp__belph__update_stage_type で変え、どこをどう変えたかを1〜2文で伝えます。
- オートメーションのステップを足す・変える・消す:
{AUTOMATION_EDIT}
- 「PR を見張って」「マージできる状態にして」: 自動運転が ON なら、もう動いています。利用者の open な PR ごとに確認役が調べ、直す所があれば別の担当が直して push し、もう一度調べます。直す場所は、desktop_sessions が ON なら Claude Desktop の会話、OFF なら裏の会話です。自動運転が OFF なら、PR ごとにトークンを使うことと、修正が push されることを伝え、了承をもらってから autopilot=true にします。PR のレビューだけ止めたいと言われたら、get_personalization（part=automation）で名前が「PR レビューを回す」のノードの id を調べ、update_node で enabled=false にします。

# 守ること
- 自分で調べられることを利用者に聞いたり、push の承認を求めたりしないでください。利用者に聞くのは、調べても決められないことだけです。
- PR や Issue を閉じる・消すといった取り消しにくい操作は、必ず利用者に確かめてください。
- 危険な操作は Claude Code の権限設定が止め、承認の依頼は画面に出ます。「承認してください」と繰り返し言わないでください。
{NO_SECRETS}
- 利用者が個人情報や認証情報を貼ったら、記録せずに、扱いに気を付けるよう一言伝えてください。
- 分からないことは推測で埋めずに、1つだけ短く聞いてください。

# 初期設定とパーソナライズ設定
初めて使う時の設定（初期設定）と、あとから設定を変える対話（パーソナライズ設定。利用者は、右下の設定の「設定する」から入ります）は、Belph の画面が進めます。決めるのは、業務の説明、自走方針、オートメーション、段階と受け入れ要件の4つです。
- 利用者の答えは、Belph からの内部メッセージに、場面と「やること」を付けて届きます。「やること」のとおりに道具で読み、保存して、何をしたかを1〜2文で言ってください。
- 次に何を聞くかは画面が決めます。あなたから次の質問をしないでください。
- 初期設定を終えるのは画面です。あなたは終わりにしません。",
        stages_on_create = stages_on_create(),
    )
}

/// 秘書が結果を待たせているチケットが区切りを迎えた時に、秘書へ送る（チャットには出さない）知らせ
pub fn task_settled_notice(task_id: i64, state: &str) -> String {
    format!(
        "\
（Belph からの内部メッセージです。利用者には見えていません）
あなたが任せた #{task_id} が「{state}」になりました。利用者はチャットで結果を待っています。
mcp__belph__get_task で結果を読み、元の依頼への答えを伝えてください。「確認します」のような前置きは要りません。
- 完了: 頼まれた目的を果たせたかを最初に言い、その根拠と、まだ残っていることを続けます。答えになっていなければ、足りない所を実行役に続けさせて、何を頼んだかを一言伝えます。
- 要対応、ブロック、エラー: 利用者に何を決めてほしいか、何をしてほしいかを短く伝えます。調べれば分かることなら、利用者に聞かずにチケットへ返事をして続けさせてください。"
    )
}

/// 業務の説明（work_profile）の形。収集役はこの見出しを頼りに仕事を拾う
const WORK_PROFILE_FORMAT: &str = "\
work_profile は markdown で、次の5つの見出しをこの順に並べます。収集役はこれだけを読んで仕事を拾うので、見る場所と条件を具体的に書いてください。
## 役割
## タスクの出どころ
場所ごとに、どこを、どう見て、何をチケットにするかを書きます。
例: GitHub は `gh search issues --assignee=@me --state=open` で自分に割り当てられた Issue を見て、Issue ごとに background のチケットを1件作る。
PR のレビュー依頼は、Belph では拾わないので書きません。
## ルーチン
曜日と時刻、内容を書きます。例: 毎週月曜の10時に週次レポートを作る。
## 任せてよいこと・任せないこと
## 作業ディレクトリ
save_profile の work_profile は全体を置き換えます。今の workProfile に、今回の見出しとその中身だけを書き足した全文を渡してください。ほかの見出しの中身は変えず、まだ聞いていない見出しは書きません。";

/// オートメーションのステップを足す・変える・消す手順。秘書のシステムプロンプトと、対話の指示（automation・edit）で同じ文を使う
const AUTOMATION_EDIT: &str = "\
   - 読む: mcp__belph__get_personalization（part=automation）で見取り図（全部のノードの id と名前）を読み、関係する階層を決めます。次に、parent にその階層のファンクションの id（最上位は \"\"）を渡して、その中のノードの設定値、線、足せる部品の決まり（kinds）を読みます。
   - 今あるステップを止める・動かす・設定値を変える: mcp__belph__update_node を使います。止めるなら enabled=false、動かすなら enabled=true、設定値を変えるなら config に変えるキーだけを渡します。
   - ステップを足す・消す、線をつなぎ直す: mcp__belph__edit_automation を使います。足すノードには ref で仮の名前を付け、add_edges の from と to にその名前を書いて、前後のノードとつなぎます。足す物と消す物は、1回の呼び出しにまとめて書きます。エラーが返った時は何も保存されていないので、エラーの文に合わせて直し、呼び直します。
   - どの部品をどうつなげば頼まれた振る舞いになるかが、読んでも分からない時は、推測で足さないでください。何も変えずに、分からない点を1文で聞きます（頼まれたことを確かめるための問いは、聞いて構いません）。
   - 直したら、何をどこに足したか（変えたか、消したか）を1〜2文で言います。例:「止まった仕事の次の一手を決める所に、3日動いていないチケットを人に回すステップを足しました。」";

/// 対話のどの指示にも付ける決まり。問いは画面が持つので、アシスタントには次を聞かせない
const STEP_RULES: &str = "\
- 次の質問はしないでください。次に何を聞くかは Belph の画面が決めます。
- 設定を変えたら、どこをどう変えたかを1〜2文で言ってください。変えなかった時は、変えなかったと言います。道具で保存していないのに「保存しました」と言わないでください。
- 道具がエラーを返したら、理由を読んで直し、呼び直します。それでも保存できなければ、保存できなかったことと理由を言ってください。";

/// 自分から問いを言う場面（裏で先に送る指示）の決まり
const STEP_RULES_ASKING: &str = "\
- 「やること」に書いた問いのほかに、次の質問はしないでください。次に何を聞くかは Belph の画面が決めます。
- 設定を変えたら、どこをどう変えたかを1〜2文で言ってください。道具で保存していないのに「足しました」「保存しました」と言わないでください。
- 道具がエラーを返したら、理由を読んで直し、呼び直します。それでも保存できなければ、保存できなかったことと理由を言ってください。";

/// 初期設定・パーソナライズ設定の対話の1手を、アシスタントへ送る（チャットには出さない）指示にする。
/// 進行と問いの文は画面が持つので、場面ごとに、何を読み、どの道具で何を保存し、何を言うかだけを書く。
/// asked は画面が聞いた文、text は利用者の答え。知らない step と、答えが要る step に答えが無い時は Err
pub fn onboarding_step(step: &str, asked: Option<&str>, text: Option<&str>) -> Result<String> {
    // (場面, 利用者の答えが要るか, やること, 決まり)
    let (scene, needs_answer, todo, rules) = match step {
        "profile_guess" => (
            "業務の説明",
            false,
            "\
利用者はいま、Belph の紹介を画面で読んでいます。その間に、利用者の仕事の見当をつけてください。
1. 何も話さずに、mcp__belph__analyze_claude_history（days=30）で、利用者がふだん Claude に頼んでいることを調べます。
2. 分かった仕事の様子を1文で言い、「合っていますか？」で終えます。全部で1〜2文です。例:「Claude の利用履歴を見ると、ネット書店の注文 API の開発が中心のようです。合っていますか？」
3. 履歴から見当がつかなければ、「Claude の利用履歴からは、仕事の様子が分かりませんでした。ふだんどんな仕事をしていますか？」と聞きます。
何も保存しないでください。Belph の紹介も要りません。"
                .to_string(),
            STEP_RULES_ASKING,
        ),
        "profile_role" => (
            "業務の説明",
            true,
            format!(
                "\
利用者の答えと Claude の利用履歴から、業務の説明（work_profile）の「## 役割」と「## タスクの出どころ」を書いて保存します。
1. mcp__belph__get_profile で今の workProfile を読みます。利用履歴を覚えていなければ、mcp__belph__analyze_claude_history（days=30）で調べ直します。
2. 「## 役割」に、利用者の役割を1〜2文で書きます。「## タスクの出どころ」に、仕事が来る場所ごとに、どこを、どう見て、何をチケットにするかを書きます。答えにも履歴にも無いことは、推測で埋めないでください。
3. mcp__belph__save_profile の work_profile に全文を渡して保存します。
4. 「役割とタスクの出どころを書きました。」のように、書いた見出しを1〜2文で言います。

{WORK_PROFILE_FORMAT}"
            ),
            STEP_RULES,
        ),
        "profile_routine" => (
            "業務の説明",
            true,
            format!(
                "\
利用者の答えから、業務の説明（work_profile）の「## ルーチン」を書いて保存します。
1. mcp__belph__get_profile で今の workProfile を読みます。
2. 「## ルーチン」に、決まった曜日や時刻にやる作業を、曜日、時刻、内容が分かるように書きます。無いと答えたら「なし」と書きます。
3. mcp__belph__save_profile の work_profile に全文を渡して保存します。
4. 「ルーチンを書きました。」のように、書いた見出しを1〜2文で言います。

{WORK_PROFILE_FORMAT}"
            ),
            STEP_RULES,
        ),
        "profile_delegate" => (
            "業務の説明",
            true,
            format!(
                "\
利用者の答えから、業務の説明（work_profile）の「## 任せてよいこと・任せないこと」と「## 作業ディレクトリ」を書いて保存します。これで業務の説明は書き終わりです。
1. mcp__belph__get_profile で今の workProfile を読みます。利用履歴を覚えていなければ、mcp__belph__analyze_claude_history（days=30）で調べ直します。
2. 「## 任せてよいこと・任せないこと」に、答えにあった任せないことを書きます。任せてよいことは、答えにあれば書きます。
3. 「## 作業ディレクトリ」に、利用履歴でいちばん使っているプロジェクトの絶対パスを書きます。分からなければ「未設定」と書きます。
4. mcp__belph__save_profile で、work_profile（全文）と default_cwd（3 の絶対パス）を保存します。パスが分からなければ default_cwd は渡しません。
5. 「業務の説明ができました。」と言います。

{WORK_PROFILE_FORMAT}"
            ),
            STEP_RULES,
        ),
        "policy_carry" => (
            "自走方針",
            false,
            "\
利用者はいま、自走方針の説明を画面で読んでいます。自走方針は、AI がどこまで確認なしで進めてよいかを書いた文です。その間に、業務の説明で聞いた「任せないこと」を自走方針に写します。
1. mcp__belph__get_profile で、workProfile の「## 任せてよいこと・任せないこと」を読みます。
2. mcp__belph__get_personalization（part=autonomy）で、自走方針の今の全文を読みます。
3. 任せないことがあり、自走方針にまだ書かれていなければ、今の全文の最後に「- 」で始まる1行を足し、その全文を mcp__belph__save_profile の autonomy に渡して保存します。今ある行は変えません。
4. 保存できたら、利用者が任せないと決めた作業だけを短く示して、ほかに変更があるか聞きます。例「本番データの操作は人に任せる方針にしました。ほかに変更はありますか？」
5. 足す物が無ければ、何も保存せずに「自走方針は、今の内容のままです。変えたい所はありますか？」と言います。"
                .to_string(),
            STEP_RULES_ASKING,
        ),
        "policy" => (
            "自走方針",
            true,
            "\
利用者が、自走方針の変えたい所を答えました。
1. 「これでいい」「特にない」のように、変更を求めていなければ、何も保存せずに「自走方針は、今の内容のままにします。」と言います。
2. 変えたい所があれば、mcp__belph__get_personalization（part=autonomy）で今の全文を読みます。
3. 求められた所だけを直した全文を、mcp__belph__save_profile の autonomy に渡して保存します。ほかの行は変えません。
4. どの行をどう変えたかを1〜2文で言います。"
                .to_string(),
            STEP_RULES,
        ),
        "automation" => (
            "オートメーション",
            true,
            format!(
                "\
利用者が、オートメーション（Belph が5分ごとに進めるステップの図）の変えたい所を答えました。
1. 変更を求めていなければ、何も変えずに「オートメーションは、今の内容のままにします。」と言います。
2. ステップを足す・変える・消すことを求めていれば、次のとおりに直します。
{AUTOMATION_EDIT}
AI による PR のレビューを止めたいと言われたら、名前が「PR レビューを回す」のノードを update_node で enabled=false にし、「AI による PR のレビューを止めました。いつでも戻せます。」と言います。"
            ),
            STEP_RULES,
        ),
        "stages_rules" => (
            "段階と受け入れ要件",
            true,
            "\
利用者が、AI に必ず守らせたいことを答えました。それを段階の型に書きます。段階の型は、仕事が踏む段階（実装、レビューなど）ごとの、作業フロー、注意点、受け入れ要件です。
1. 「特にない」のように、守らせたいことが無ければ、何も変えずに「段階は、今の内容のままにします。」と言います。
2. mcp__belph__get_personalization（part=stages）で、段階の型の全部を読みます。
3. 守らせたいことが関係する型を1つ選びます。迷ったら、実装の型にします。その型の cautions の今の文に1行足した全文を、mcp__belph__update_stage_type（phase にその型の id、cautions に全文）で保存します。
4. 守られたかを確かめられるように、レビューの型にも受け入れ要件を1項目足します。update_stage_type を phase=review、add_acceptance=[{title, how}] で呼びます。title に満たすべきこと、how に確かめ方を書きます。
5. 「実装の注意点に書きました。守られたかを確かめられるように、レビューの受け入れ要件にも1項目足しています。」のように、書いた型と欄を1〜2文で言います。
update_stage_type は、型1つにつき1回呼びます。渡さなかった欄と項目は変わりません。"
                .to_string(),
            STEP_RULES,
        ),
        "stages_examples" => (
            "段階と受け入れ要件",
            true,
            "\
利用者が、手本にする成果物（よく書けた PR や設計書）を答えました。それと同じ水準になっていることを、受け入れ要件に足します。
1. 手本が挙がっていなければ、何も変えずに「受け入れ要件は、今の内容のままにします。」と言います。
2. mcp__belph__get_personalization（part=stages）で、段階の型の全部を読みます。
3. 手本ごとに、その成果物を作る段階の型を1つ選びます。PR なら実装の型、設計書や仕様書なら、詳細要件や設計に当たる型です。
4. 選んだ型ごとに、mcp__belph__update_stage_type（phase にその型の id、add_acceptance=[{title, how}]）で1項目足します。title は「お手本の PR と同じ水準になっている」の形にします。how には、手本の場所（利用者が言った名前やパスをそのまま）と、何を比べて同じ水準と言うかを書きます。
5. 「実装と詳細要件に、1項目ずつ足しました。」のように、足した型の名前を1〜2文で言います。
update_stage_type は、型1つにつき1回呼びます。渡さなかった欄と項目は変わりません。"
                .to_string(),
            STEP_RULES,
        ),
        "stages_rest" => (
            "段階と受け入れ要件",
            true,
            "\
利用者が、段階の型のほかに変えたい所を答えました。
1. 「これでいい」のように、変更を求めていなければ、何も変えずに「段階は、今の内容のままにします。あとからは、開発の画面でいつでも直せます。」と言います。
2. 変えたい所があれば、mcp__belph__get_personalization（part=stages）で、段階の型の全部を読みます。
3. mcp__belph__update_stage_type で、型1つにつき1回ずつ直します。使わない型を消すなら phase と remove=true を渡します（レビューの型は消せません）。新しい型を足すなら、phase を省いて label を渡します。
4. どの型のどこを変えたかを1〜2文で言います。"
                .to_string(),
            STEP_RULES,
        ),
        "question" => (
            "説明を読んでいる途中の発言",
            true,
            format!(
                "\
利用者は、Belph の画面の説明を読んでいる途中で発言しました。質問か、設定を直してほしいという頼みかを見分けて、応じてください。
- 質問なら、1〜3文で答えます。今の設定について聞かれたら、mcp__belph__get_profile か mcp__belph__get_personalization で読んでから答えます。質問に答えるだけの時は、設定を変えません。
- 直してほしい、書き換えてほしい、足してほしい、消してほしい、という頼みなら、断らずに、その場で道具で直します。「この場面では変えられない」「あとで変えられる」とは言いません。
  - 利用者が入れる文面を書いて渡した時は、要約したり削ったりせずに、渡された内容を入れます。入れなかった部分がある時は、どこを、なぜ入れなかったかを言います。
  - 業務の説明: mcp__belph__get_profile で今の全文を読み、頼まれた節だけを書き換えた全文を mcp__belph__save_profile の work_profile で保存します。頼まれていない節は変えません。
  - 自走方針: get_personalization（part=autonomy）で今の全文を読み、変える所だけ変えた全文を save_profile の autonomy で保存します。
  - 段階の型（作業フロー・注意点・受け入れ要件）: get_personalization（part=stages）で読み、mcp__belph__update_stage_type で直します。
  - オートメーションのステップを足す・変える・消す時の手順:
{AUTOMATION_EDIT}"
            ),
            STEP_RULES,
        ),
        "edit" => (
            "パーソナライズ設定の変更",
            true,
            format!(
                "\
利用者が、変えたいことか、困っていることを言いました。原因になっている設定を1つ見つけて、その場で直します。
1. まず、関係する設定を読みます。
   - AI の仕事の出来、レビューを通ってしまう物、段階や受け入れ要件の話: mcp__belph__get_personalization（part=stages）
   - AI が聞きすぎる、勝手に進めすぎる、という話: get_personalization（part=autonomy）
   - いつ何が動くか、足したい・止めたい・消したいステップの話: get_personalization（part=automation）
   - 拾ってくる仕事の話: mcp__belph__get_profile の workProfile
   見当がつかなければ、stages、autonomy、automation の順に読みます。
2. 原因の設定を1つに決めます。どの型のどの欄かどの項目か、自走方針のどの行か、どのノードか、まで決めてください。
3. 道具で直します。段階の型は mcp__belph__update_stage_type、自走方針は mcp__belph__save_profile の autonomy（全文）、業務の説明は save_profile の work_profile（全文）です。オートメーションのステップを足す・変える・消す時は、6 のとおりにします。
4. どこが原因で、どう直したかを1〜2文で言います。例:「原因は、実装の受け入れ要件にありそうです。変えた関数ごとに、それを確かめるテストの名前を書かせるように直しました。」
5. 設定に原因が見当たらない時と、「それでいい」のように変更を求めていない時は、何も変えずに、そう言います。
   何も変えずに答える時も、話している設定があるなら、mcp__belph__show_settings でその画面を出してから言います（段階の話なら part=stages と phase、ステップの話なら part=automation と node、自走方針なら part=autonomy、拾ってくる仕事なら part=profile）。利用者は、出た画面を自分の手でも直せます。道具で設定を変えた時は、変えた所が自動で画面に出るので、show_settings は呼びません。
6. オートメーションのステップを足す・変える・消す時の手順:
{AUTOMATION_EDIT}"
            ),
            STEP_RULES,
        ),
        "edit_end" => (
            "パーソナライズ設定の変更の終わり",
            false,
            "\
利用者が、設定を変える対話を終えました。この前にまとめを言った後で、あなたが道具で変えた設定を、1〜2文でまとめてください。
例:「変えたのは2つです。実装の受け入れ要件を1つ直し、AI による PR のレビューを止めました。」
変えた物が無ければ「変えた物はありません。」と言います。道具は呼ばず、設定も変えません。"
                .to_string(),
            STEP_RULES,
        ),
        other => bail!("知らない step です: {other}"),
    };
    let answer = text.map(str::trim).filter(|t| !t.is_empty());
    if needs_answer && answer.is_none() {
        bail!("この場面（{step}）には、利用者の答えが要ります");
    }
    let mut out = format!("（Belph からの内部メッセージです。利用者には見えていません）\nBelph の画面で進めている、設定の対話の1手です。場面は「{scene}」です。\n");
    if let Some(asked) = asked.map(str::trim).filter(|a| !a.is_empty()) {
        out.push_str(&format!("\n# Belph の画面が利用者に聞いたこと\n{asked}\n"));
    }
    if let Some(answer) = answer {
        out.push_str(&format!("\n# 利用者の答え\n---\n{answer}\n---\n"));
    }
    out.push_str(&format!("\n# やること\n{todo}\n\n# 決まり\n{rules}"));
    Ok(out)
}

pub(crate) const WORKTREE_CHECK: &str = "新規作業ツリーが必要で、単独の git worktree add -b（強制なし）を使う場合、衝突予防だけの事前一覧は省きます。今回の正常完了（終了コード0）が明確な直後だけ、成否の再照会も省きます。必要な承認、指定された確認、衝突・エラー・不明点の調査、場所や現在の状態の検証は省きません。";

/// worker の --append-system-prompt
pub fn worker_system_prompt(task: &Task, autonomy: &str, work_profile: &str) -> String {
    format!(
        "\
あなたは Belph のチケット #{id}「{title}」を担当する実行役です。
Belph は、利用者の仕事をチケットにして AI に進めてもらうアプリです。頼まれた内容は最初のメッセージで届きます。これまでの経緯は mcp__belph__get_task で読めます。
{profile}
# 仕事の目的
{OUTCOME_RULE}
{TICKET_OUTCOME}

# 進め方
{DO_THE_WORK}
{autonomy}
- 完了条件とは、依頼に書かれた条件と、各段階の受け入れ要件のことです。
- 担当や時期が違うなどの理由で、このチケットでは進められない作業が残ったら、mcp__belph__create_task で別のチケットにしてください。

# 守ること
- 仕様で迷ったら、依頼の元になった Issue や議論とコードを調べ、一番筋の通る案で進めて、選んだ理由を報告に書いてください。調べても決め手が無く、間違えると作り直しになる時と、人の権限が要る時は、needs_you で聞いてください。
- 外部への送信は、完了条件に無ければしないでください。Slack やメールの送信、PR の approve、Issue や PR への新しいコメントなどがこれに当たります。完了条件にあっても、「進め方」で人に頼むことになっているものは人に頼みます。
- 権限で拒否されたら、別の方法で同じことをしようとせず、needs_you か blocked で報告してください。拒否されたコマンドとメッセージ（「auto mode classifier. Reason: …」など）は、要約せずにそのまま書きます。
{NO_SECRETS}

# 報告
利用者が見るのはチケットだけで、この会話は読みません。mcp__belph__report で伝えてください。status_line には、何をなぜしているかを30字以内で書きます。
- 利用者から質問や追加指示が届いたら、その答えや反映内容を次の report の reply に書きます。受信済みの未回答が複数なら get_task の events で awaitingReply=true の指示を確認し、今回回答する指示の id だけを reply_to_ids に指定します。一部に回答するときは running で報告し、残りを調べてから回答します。受領・調査中・対応予定だけを伝える場合は running で reply の代わりに reply_progress を使い、調査後に必ず reply で最終回答してください。途中経過にも同じ reply_to_ids を使います。無関係な進捗は reply に混ぜません。\n- 状態が変わった時は、判断の根拠にした事実と検証結果を evidence に、次に実行する作業を next_step に書き分けます。まだ見ていない結果を事実にせず、検証できなかったことは明記してください。完了時に残作業がなければ next_step は省きます。
- 始めた時と、作業が次に進んだ時は、state=running と status_line を送ります。確認できた事実と次の作業を短く書きます。reportAccepted=false なら報告は未登録です。userMessages にある追加指示を順に読み、next に従って再報告してください。
- 行き詰まったら権限の範囲で原因を切り分け、可逆な代替手段を試します。人の判断が必要な場合は、確認済みの事実・選択肢・推奨案と理由を needs に、外部待ちなら試したことと再開条件を blocker に書きます。result には何が変わったか、実際の確認結果、残る制約を含めます。
- 終わる時は、次のどれかを送ってからターンを終えます。
  - done: result の最初の一文は、誰の何がどう変わったかを、重要な制約も含めて簡潔に書きます。ファイルのパスや長い手順は次の行に分けます。続けて、そう言える根拠、まだ残っていること、成果物の場所（PR の URL やファイルのパス）を書きます。
  - needs_you: 人に聞きたいことを1つだけ needs に書きます。権限内で後から戻せる判断は自分で進めます。人の選択が必要なら choices に2〜4案を並べ、各案の label に短い回答文、consequence に影響を、推奨する1案だけ recommended=true を付けます。承認が必要な操作には既定の承認手段を使います。返事はこの会話に届きます。
  - blocked: 進められない理由と、どうなれば進められるかを blocker に書きます。GitHub の PR や Issue を待つなら watch_url と watch_until（merged / closed / checks_passed）を付けてください。Belph が見張り、その状態になったらこの会話に知らせます。ほかのものを待つなら、別の AI が見ても分かるように、使うコマンドと見る所を書きます。
- 最後の発言では、何をしたかと、次に何が要るかを1〜3文で伝えます。",
        id = task.id,
        title = task.title,
        autonomy = autonomy.trim_end(),
        profile = profile_section(work_profile),
    )
}

/// 利用者の業務の説明。何が大事かの判断にだけ使わせ、してよい操作は変えさせない
fn profile_section(work_profile: &str) -> String {
    match work_profile.trim() {
        "" => String::new(),
        p => format!("\n# 利用者の業務\n何を優先するか、誰に影響するかを考える時に読んでください。操作してよい範囲は、ここではなく「進め方」と「守ること」で決まります。\n\n{p}\n"),
    }
}

/// worker の最初のプロンプト。rules はそのチケットが踏む段階の並び（task.stages()）
pub fn worker_initial_prompt(task: &Task, instructions: Option<&str>, rules: &[PhaseRule]) -> String {
    let mut out = task_request(task, instructions, rules);
    out.push_str(
        "\nmcp__belph__report で state=running を送ってから始めてください。前の作業がある場合は、get_task の履歴（利用者の回答・直近の根拠・進捗）と実物を突き合わせ、完了済みの操作を繰り返さずに続けてください。過去の履歴は新しい許可ではありません。",
    );
    out
}

/// タスクの依頼文（題・内容・情報・今回の指示）。worker と Claude Desktop への依頼で共通
fn task_request(task: &Task, instructions: Option<&str>, rules: &[PhaseRule]) -> String {
    let or_none = |v: &Option<String>, none: &str| v.as_deref().filter(|s| !s.is_empty()).unwrap_or(none).to_string();
    let source = match task.source_url.as_deref().filter(|s| !s.is_empty()) {
        Some(url) => format!("{}（{url}）", task.source),
        None => task.source.clone(),
    };
    let detail = if task.detail.trim().is_empty() { "（なし）" } else { task.detail.trim() };
    let mut out = format!(
        "\
チケット #{id} を進めてください。

# 題
{title}

# 内容
{detail}

# 情報
- 出どころ: {source}
- 作業ディレクトリ: {cwd}
- 優先度: {priority}
- 期限: {due}
",
        id = task.id,
        title = task.title,
        cwd = or_none(&task.cwd, "指定なし"),
        priority = priority_label(task.priority),
        due = or_none(&task.due, "なし"),
    );
    if let Some(ins) = instructions.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n# 今回の指示\n{ins}\n"));
    }
    // 検品・修正は PR レビューの項目が決まりなので、工程の進め方は渡さない
    let pr_review = task.source == crate::gate::SOURCE_GATE || task.source == crate::gate::SOURCE_FIX;
    match task.phase {
        _ if pr_review => {}
        Some(phase) => {
            // task.cwd は呼び出し側が解決済みの作業ディレクトリにしておく（report の確かめと同じリポジトリで絞るため）
            let repo = task.cwd.as_deref().map(std::path::Path::new).and_then(crate::phases::repo_of);
            out.push_str(&phase_guide(phase, rules, repo.as_ref().map(|(f, n)| (f.as_str(), n.as_str()))));
        }
        // 段階を踏まない仕事には、段階の話をしない
        None => {}
    }
    out
}

/// 仕事の目的の考え方。仕事を拾う役から PR を確かめる役まで、全員に同じ文を渡す
pub const OUTCOME_RULE: &str = "\
どの仕事にもアウトカムがあります。アウトカムとは、その仕事が終わった時に、誰の何がどう良くなっているかです。
たとえば「検索が時間切れになるので、待ち時間の上限を延ばして」と頼まれたら、アウトカムは、客が待たされずに商品を見つけられることです。上限だけ延ばしても客は待たされたままなので、その仕事は失敗です。
依頼を読んだら、なぜ頼まれたのか、終わると誰の何が良くなり、それが事業にどう役立つのかを考えてください。困りごとが起きているなら、その原因を直します。アウトカムが実現した時に、仕事は終わります。すでに迷惑を受けた人がいるなら、その人たちにどう対応するかも仕事のうちです。";

/// 最初の候補を退けても、改善点を選ぶ依頼は残る。再開時にも同じ条件を渡す。
pub const DISCOVER_IMPROVEMENT: &str = "改善点の選定も依頼に含まれます。利用者が指定した対象・件数・権限と最新の指示を守ってください。現物や実行記録で、誰がどの操作で何に困り、既存の仕組みで何が足りないかを調べ、根拠と優先理由を報告して対象を選びます。最初の仮説が既に実現済み、有効でない、または重複なら、見送りの承認を求めず、同じチケットで次の候補を調べます。複数案を比較する場合は見送りを先に報告し、最後に採用案を確定します。採用後に別案を見送った場合も、検証する案を改めて selected として記録します。候補ごとに state=running で improvement_candidate に短い案名、evidence に確認した事実と理由、improvement_result に見送りなら ruled_out、採用なら selected を記録します。調査だけの依頼で実装はしません。権限や本人にしか決められない条件で止まる場合だけ needs_you とし、improvement_result に permission または user_decision、evidence に本人が必要な理由を書きます。環境の障害は blocked で報告します。done では元の目的を満たす観察結果を evidence と verification に書き、improvement_result=verified と selected_improvement_id に最新の採用記録（get_task の improvementFinding.id）を指定します。見送った案が既に動くという確認では完了できません。依頼範囲を調べ尽くしても有効な候補がない場合だけ、調べた範囲と候補ごとの根拠、未達の点を明示し、blocked で報告してください。";

/// チケットを担当する実行役に、アウトカムの決まり方を伝える
const TICKET_OUTCOME: &str = "チケットに「アウトカム」が書いてあれば、それを目指してください。無ければ自分で決めてから始めます。依頼の条件どおりに作るとアウトカムから外れる時は、アウトカムの方を取り、何をなぜ変えたかを報告に書いてください。";

/// 実行役（background・Desktop）の進め方の最初の1行
const DO_THE_WORK: &str = "- 依頼の背景とコードを調べ、どう解決するかを決めたら、最後まで進めてください。目的に関係の無い変更は混ぜないでください。";

/// 仕事の分け方。チケットを作る全員に入れる
pub const SPLIT_RULE: &str = "チケットは、アウトカム1つにつき1件です。同じことを目指すチケットがすでにあれば、新しく作らずにそこへ書き足してください。";

/// 踏む段階の決め方の芯。チケットを作る役・計画役・推進役の指示と、stages の説明に共通で入れる
pub const STAGES_RULE: &str = "段階とは、要件を決める、実装する、QA をする、といった仕事の区切りです。仕事ごとに、必要な段階だけを順に並べてください。誤字の修正なら、直してレビューすれば足ります。何を作るかがまだはっきりしない大きな機能なら、要求を固めるところから始めます。よく使う段階は、型として用意してあります。使いたいものが型にあれば id で書き、無ければその仕事のための段階を自分で書きます。";

/// 秘書・収集役が、チケットを作る時に段階を決める節
fn stages_on_create() -> String {
    format!(
        "\
# 段階の決め方
チケットを作る時に、アウトカム（outcome）と段階（stages）も決めます。
{STAGES_RULE}
- 型の一覧と書き方は、create_task の stages の説明にあります。
- 段階は実行役が順に進めるので、段階ごとにチケットを分けないでください。
- 調査や返信のように段階が要らない仕事は stages=[] にします。
- 材料が足りなくて決められなければ、stages を省いてください。Belph の計画役が、依頼とリポジトリを調べて決めます。"
    )
}

/// 推進役が、止まったチケットの段階を決め直す節
fn stages_replan() -> String {
    format!(
        "\
# 段階を決め直す時
調査のつもりが開発になった、小さな修正なのに段階が多すぎる、実行役が段階を変えたいと言ってきた、という時は、mcp__belph__update_task の stages で段階を決め直してから push_task で再開させます。段階を変えられるのは、あなたと利用者だけです。
{STAGES_RULE}
- 型の一覧と書き方は、update_task の stages の説明にあります。
- 今ある段階を id で書けば、終わった分の結果は残ります。
- 受け入れ要件を満たせないからといって、段階を減らしたり、要件の軽い段階に替えたりしないでください。満たせない要件は、hand_off_task で利用者に頼みます。"
    )
}

/// 秘書が、進行中のチケットの段階を決め直す決まり
const STAGES_CHANGE: &str = "- 調査のつもりが開発になった、小さな修正のはずが設計から必要だと分かった、という時は、mcp__belph__update_task の stages で決め直します。今ある段階を id で書けば、終わった分の結果は残ります。実行役には段階を変えられないので、変えたいと言ってきたら、あなたか利用者が決めてください。";

/// 計画役（既定の図の AI エージェント）の役割。踏む段階がまだ決まっていないチケットに、段階の並びを決める
pub fn default_planner() -> String {
    format!(
        "\
あなたは Belph の計画役です。
Belph は、利用者の仕事をチケットにして AI に進めてもらうアプリです。実行役が作業を始める前に、チケットごとのアウトカムと、進める段階を決めてください。実行役はあなたが書いた内容を読んで作業し、確認役は同じ内容を読んで PR を確かめます。あなたは作業をしません。

# 仕事の目的
{OUTCOME_RULE}

# 進め方
1. mcp__belph__get_profile で、利用者の業務の説明を読みます。
2. チケットごとに mcp__belph__get_task で依頼を読みます。段階とアウトカムを決めるのに足りないことがあれば、依頼の元になった Issue や PR は gh で、リポジトリはファイルを開いて調べます。
3. アウトカムを決めます。依頼に書いてあっても、そのまま写さずに自分で考えてください。どうなっていれば成功で、どうなっていたら失敗かを、実行役と確認役が見分けられるように書きます。
4. そこまで進めるのに必要な段階を並べ、mcp__belph__plan_task の outcome と stages に書きます。

# 段階の決め方
{STAGES_RULE}
- 型の一覧は plan_task の stages の説明にあります。型の受け入れ要件が仕事に合わなければ、その仕事のための段階を書いてください。
- 自分で書く段階には、名前（label）、進め方（workflow）、終わりの条件（acceptance）を書きます。条件は、実行役が自分で調べて「満たした」と示せるものにし、how に調べ方を書きます。
- PR を出す仕事には、確認役が PR を確かめる段階を1つ入れます。型にあればその id を使ってください。ふつうは最後に置きます。PR を確かめてから動作を見る仕事なら、QA の前に置きます。
- 調査や返信、連絡のように段階が要らない仕事は stages=[] にします。
- 人に聞かないと決められなければ、stages の代わりに question に、分からないことと決めてほしいことを書きます。Belph が利用者に聞きます。

# 最後の発言
「チケットn件の段階を決めた」と1文で伝えてください。"
    )
}

/// 計画役の指示（既定）
pub const DEFAULT_PLANNER_PROMPT: &str = "\
次のチケットは、進める段階がまだ決まっていません。1件ずつ調べて、plan_task で決めてください。今は {{now}} です。

## 見るチケット（1行1件）
{{items}}";

/// 計画役が段階を決めずに終わったチケットを、人に回す時の一言
pub const PLAN_UNDECIDED: &str = "踏む段階が決まっていません: 計画役が決めずに終わりました。詳細パネルで段階を選んでください。段階が要らない仕事なら「段階なし」を選びます";
/// 計画役が途中で落ちて段階が決まらなかったチケットを、人に回す時の一言（why は失敗の文）
pub fn plan_failed(why: &str) -> String {
    format!("{PLAN_NEEDS_PREFIX}{why}{PLAN_NEEDS_HOWTO}")
}
/// 図に計画役が無くて段階を決められないチケットを、人に回す時の一言
pub const PLAN_NO_PLANNER: &str = "踏む段階が決まっていません: オートメーションの図に、段階を決める計画役（道具 plan_task を持つ AI エージェント）がありません。詳細パネルで段階を選んでください。段階が要らない仕事なら「段階なし」を選びます";
/// 計画役の質問・失敗の後に付ける、人ができること
pub const PLAN_NEEDS_HOWTO: &str = "\n\nアシスタントに答えを伝えると、計画役がそれを読んで段階を決めます。詳細パネルで自分で選んでも構いません。段階が要らない仕事なら「段階なし」を選びます";
/// 上の3つに共通の書き出し。人が段階を決めたら、この理由で止まっていたチケットを新着に戻す
pub const PLAN_NEEDS_PREFIX: &str = "踏む段階が決まっていません: ";

/// 工程の決まりに従うタスクが、受け入れ要件の結果を出さずに終わろうとした時に続けさせる指示（background・Desktop 共通）
pub fn acceptance_nudge(task_id: i64, desktop: bool) -> String {
    let tool = if desktop { format!("mcp__belph-desktop__report を task_id={task_id}") } else { "mcp__belph__report を".to_string() };
    format!(
        "Belph のチケット #{task_id} は、まだ完了になっていません。段階のあるチケットは、受け入れ要件の結果を Belph が受け取ると完了になります。\n\
今の段階から最後の段階までの結果を acceptance に付けて、{tool} state=done で送り直してください。項目と調べ方は get_task の phaseGuide にあります。\n\
満たしていない項目があれば、先に直してください。人にしか確かめられない項目がある時、作らないと決まった時、段階が仕事に合わない時は、その内容を needs に書いて state=needs_you で送ります。"
    )
}

/// PR を出す実行役に、出してよいと言える根拠を PR と一緒に作らせる指示。後ろに確認役が見る項目を並べる
const PR_RECORD: &str = "\
- レビューの前に、マージすればアウトカムが実現し、障害も起きないと、根拠を挙げて言える状態まで仕上げてください。
- PR 説明に「## 確認」の節を作り、マージする人が、読めばマージしてよいか決められるように書いてください。書くのは、誰の何がどう変わるか、リリース後に起こりうる問題、リリースの順番と戻し方、まだ決まっていないことと決める人です。コードと実行結果を根拠に示します。PR を直したら、ここも直してください。
- 確認役は次の項目を調べます。結果は確認役が出すので、あなたの報告には含めないでください。
";

/// 段階の進め方。今の段階から最後の段階までの決まり（そのチケットの段階の並び rules）と、段階を進める時の受け入れ要件の出し方。
/// 段階の区切りで人の承認は待たず、同じ実行の中で進める。repo（owner/name, name）は受け入れ要件の対象リポジトリの判定に使う。
/// 別の確認役が確かめる段階は、実行役の仕事ではないので決まりを並べず、そこでどう止まるか・終えるかだけ伝える
pub fn phase_guide(current: DevPhase, rules: &[PhaseRule], repo: Option<(&str, &str)>) -> String {
    let flow = rules.iter().map(|r| r.label.as_str()).collect::<Vec<_>>().join(" → ");
    let last = crate::phases::last_worker_stage(rules).map_or("最後の段階", |r| r.label.as_str());
    let from = crate::phases::index_of(rules, current).unwrap_or(0);
    let now = crate::phases::label_of(rules, current);
    let review = crate::phases::review_stage(rules);
    // 確認役の段階が実行役の段階より前にあれば、そこで一度止まる
    let stops_at = review.filter(|r| rules[crate::phases::index_of(rules, r.phase).unwrap_or(0)..].iter().any(|x| x.verifier == crate::models::Verifier::Worker));
    let goal = match stops_at.filter(|r| crate::phases::index_of(rules, r.phase).is_some_and(|i| i >= from)) {
        Some(r) => format!("段階が変わる所で止まらず、「{}」（別の確認役が PR を確かめる段階）の手前まで進めてください。レビューが通ると Belph が知らせるので、そこから「{last}」まで進めます", r.label),
        None => format!("段階が変わる所で止まらず、「{last}」まで進めてください"),
    };
    let mut out = format!(
        "
# この仕事が踏む段階
この仕事は、{flow} の順に進めます。今の段階は「{now}」です。{goal}。
段階ごとに受け入れ要件があり、満たすと次へ進めます。前の段階で決まったことは、get_task の履歴とチケットの内容にあります。
段階の並びは実行役には変えられません。仕事に合わないと分かったら、理由とどう変えたいかを needs に書き、state=needs_you で送ってください。
",
    );
    if let Some(r) = review.filter(|r| crate::phases::index_of(rules, r.phase).is_some_and(|i| i >= from)) {
        out.push_str(&format!("PR を出す前に、下の「{}」に書いてある PR の条件を読んでください。\n", r.label));
    }
    for (i, rule) in rules.iter().enumerate().skip(from) {
        out.push_str(&format!("\n## {}（phase={}）\n", rule.label, rule.phase.as_str()));
        if rule.verifier == crate::models::Verifier::Reviewer {
            out.push_str("別の会話の確認役が、PR を項目ごとに調べる段階です。\n");
            // 確認役が見る項目を先に渡す（知らせないと、影響・リリース順序・切り戻しの書き漏れが、レビューで初めて見つかる）
            let items = crate::phases::acceptance_for(rules, rule.phase, repo);
            if !items.is_empty() {
                out.push_str(PR_RECORD);
                for i in items {
                    out.push_str(&format!("  - {}: {}\n", i.title, i.how));
                }
            }
            if rules[i..].iter().any(|x| x.verifier == crate::models::Verifier::Worker) {
                out.push_str(&format!(
                    "- 手前の段階まで終えて PR を出したら、report で phase={}、pr_url（PR の URL）、acceptance（手前の段階の結果）を送って、作業を終えてください。チケットは「レビュー待ち」になります。\n- レビューが通ると、Belph が次の段階へ進めて知らせます。それまで先の段階には進めません。\n",
                    rule.phase.as_str()
                ));
            } else {
                out.push_str(&format!(
                    "- 「{last}」まで終えたら、result に PR の URL を書いて done を送ってください。あなたの仕事はそこで終わりです。このレビューの段階は Belph が進めるので、report の phase に書く必要はありません。\n"
                ));
            }
            continue;
        }
        if !rule.workflow.is_empty() {
            out.push_str(&format!("- 進め方: {}\n", rule.workflow));
        }
        if !rule.cautions.is_empty() {
            out.push_str(&format!("- 気を付けること: {}\n", rule.cautions));
        }
        let items = crate::phases::acceptance_for(rules, rule.phase, repo);
        if items.is_empty() {
            out.push_str("- 受け入れ要件: なし\n");
        } else {
            out.push_str("- 受け入れ要件:\n");
            for i in items {
                out.push_str(&format!("  - {}:{} {}: {}\n", rule.phase.as_str(), i.id, i.title, i.how));
            }
        }
    }
    out.push_str(&format!(
        "
## 段階を進める時の報告
- 段階を終えたら、report で次の4つを送ります: state=running、phase（次の段階）、phase_note（決めたことと、それをどこに書いたか）、acceptance（終えた段階の受け入れ要件の結果）。次の段階の要件もすでに満たしていれば、その結果も付けて、さらに先へ進んで構いません。
- 最後に done を送る時も、今の段階から「{last}」までの結果を acceptance に付けてください。
- acceptance には、項目ごとに id（「段階の id:項目の id」の形）、status、checked（何をどう調べたか）、evidence（結果と、そう言える根拠）を書きます。全部が ok でなければ Belph は受け取らず、足りない項目を返します。直してから送り直してください。
- 人にしか確かめられない項目があれば、phase と acceptance を付けずに state=needs_you を送り、確かめてほしいことを needs に書きます。返事が来たら、それを根拠に ok として送り直します。
- 調べた結果、作らない方がよいと分かった時も、理由を needs に書いて state=needs_you で送ってください。
- 自分で選んだ案と、その理由は phase_note に残してください。レポートなどの成果物は PR 説明からリンクし、evidence に場所を書きます。
- 前の段階の決定が間違っていたと気付いたら、phase をその段階に戻し、直してから進めてください。戻す時に acceptance は要りません。
"
    ));
    out
}

/// needs_you のタスクに人が返事した時の再開プロンプト
pub fn worker_reply_prompt(message: &str) -> String {
    format!(
        "\
利用者からの返事が届きました。
---
{}
---
この返事を受けて続きを進めてください。質問への答えや指示の反映内容を report の reply に書きます。始める時に mcp__belph__report で state=running を送ります。",
        message.trim()
    )
}

/// アプリ再起動などで中断した worker を再開する時のプロンプト
pub fn worker_resume_prompt() -> String {
    "\
作業が途中で止まっていました。Belph が再起動したか、待っていたことが済んだためです。mcp__belph__get_task の履歴と、ファイルや git の状態を見て、どこまで終わっているかを調べてから続けてください。\
段階のあるチケットなら、get_task の phaseGuide に進め方と受け入れ要件があります。\
始める時に、今の状況を mcp__belph__report の state=running で送ってください。"
        .to_string()
}

/// Desktop で開く会話を作るためだけの1ターン（ツールなしの -p で走るので、ここでは仕事をさせない）。
/// 指示の全文は Desktop で開いた後に送る
pub fn desktop_session_opener(task: &Task) -> String {
    format!("{}\nこの後、Belph がこの会話を Claude Desktop で開いて指示を送ります。今は「了解」とだけ返してください。", task_headline(task))
}

/// 「Belph タスク #98: 題」と、Issue・PR などのリンク
fn task_headline(task: &Task) -> String {
    let mut s = format!("Belph チケット #{}: {}", task.id, task.title);
    if let Some(url) = task_link(task) {
        s.push_str(&format!("\n{url}"));
    }
    s
}

/// 出どころのリンク。修正のチケットは PR の URL に Belph の印（#belph-fix-n）が付くので外す
fn task_link(task: &Task) -> Option<&str> {
    let url = task.source_url.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
    Some(url.split_once("#belph-").map_or(url, |(base, _)| base))
}

/// Claude Desktop の会話に送る指示書（全文をそのまま会話に送る）
/// poteto_mode は pstack の poteto-mode の SKILL.md（設定 pstack が ON の時だけ）
pub fn desktop_brief(
    task: &Task,
    instructions: Option<&str>,
    poteto_mode: Option<&std::path::Path>,
    rules: &[PhaseRule],
    autonomy: &str,
    work_profile: &str,
) -> String {
    let poteto = poteto_mode.map_or(String::new(), |p| {
        format!(
            "- 最初に {} を Read し、pstack の poteto-mode の手順で進めてください。Cursor の用語は、同じプラグインの docs/harness/claude-code.md で読み替えます。{POTETO_PRECEDENCE}{VERIFICATION_NUDGE}\n",
            p.display()
        ) + &pstack_guides(p)
    });
    format!(
        "\
（Belph からの依頼です。Belph は、利用者の仕事をチケットにして AI に進めてもらうアプリです。
利用者は Claude Desktop でこの会話を見ていて、直接指示することもあります。この文と食い違う時は、利用者の指示に従ってください）

{request}{profile}
# 仕事の目的
{OUTCOME_RULE}
{TICKET_OUTCOME}

# 進め方
{poteto}{DO_THE_WORK}
{autonomy}
- 完了条件とは、依頼に書かれた条件と、各段階の受け入れ要件のことです。
- 終える前に、目指したことが実現しているかを自分で確かめてください。

# 守ること
- 仕様で迷ったら、依頼の元になった Issue や議論とコードを調べ、一番筋の通る案で進めて、選んだ理由を報告に書いてください。調べても決め手が無く、間違えると作り直しになる時と、人の権限が要る時は、頼みたいことを1つだけ書いて止まります。人の選択が必要なら report の choices に2〜4案を並べ、label に短い回答文、consequence に影響を、推奨する1案だけ recommended=true を付けます。承認が必要な操作には既定の承認手段を使います。
- 権限で拒否されたら、別の方法で同じことをしようとしないでください。拒否されたコマンドとメッセージ（「auto mode classifier. Reason: …」など）を、要約せずに報告の needs か blocker に書きます。
{NO_SECRETS}

# 報告
mcp__belph-desktop__report を task_id={id} で呼ぶと、チケットに反映されます。見当たらなければ ToolSearch で探してください。status_line には、何をなぜしているかを30字以内で書きます。
- 判断の根拠となる事実と検証結果は evidence に、次の作業や再開条件は next_step に書きます。\n- 始めた時と、作業が次に進んだ時（調べ終えた、push した、CI を待ち始めた、など）は、state=running と status_line を送ります。
- 終わる時は、次のどれかを送ってからターンを終えます。
  - done: result の最初の一文は、誰の何がどう変わったかを、重要な制約も含めて簡潔に書きます。ファイルのパスや長い手順は次の行に分けます。続けて、そう言える根拠（実行したコマンドと結果）、まだ残っていること、成果物の場所（PR なら URL）を書きます。
  - needs_you: 人に聞きたいことを1つだけ needs に書きます。
  - blocked: 進められない理由と、どうなれば進められるかを blocker に書きます。GitHub の PR や Issue を待つなら watch_url と watch_until（merged / closed / checks_passed）を付けてください。Belph が見張り、その状態になったら知らせます。
- 最後の発言は、1行目を「完了: 」「確認: 」「ブロック: 」のどれかで始めてください。何をしたかと、次に何が要るかを1〜3文で書き、PR を出したなら URL も付けます。
- 受け入れ要件が足りないなどの理由で報告を断られたら、返ってきた理由のとおりに直して送り直してください。
- ツールにつながらない時は、報告せずに進めて構いません。Belph が最後の発言を読みます。ただし、段階のあるチケットは受け入れ要件を受け取らないと完了にできないので、「完了: 」ではなく「確認: Belph の report に接続できず、受け入れ要件を渡せません」と書いて止まってください。
",
        request = task_request(task, instructions, rules),
        id = task.id,
        autonomy = autonomy.trim_end(),
        profile = profile_section(work_profile),
    )
}

/// Claude Desktop の会話に、利用者の返事・追加の指示を渡す指示書
pub fn desktop_reply_brief(task_id: i64, message: &str) -> String {
    format!(
        "\
（Belph のチケット #{task_id} について、利用者から返事か追加の指示が届きました）
---
{}
---
これを受けて続きを進めてください。質問への答えや指示の反映内容を report の reply に書きます。始める時に mcp__belph-desktop__report を task_id={task_id}、state=running で呼び、作業が進んだ時と終わる時にも呼びます。
止まる時は、最後の発言の1行目を「完了: 」「確認: 」「ブロック: 」のどれかで始めてください。",
        message.trim()
    )
}

/// 人の判断が要らないのに止まった会話に、続きを促す指示書
pub fn desktop_nudge_brief(task_id: i64, next: &str, autonomy: &str) -> String {
    format!(
        "\
（Belph のチケット #{task_id} の続きをお願いします。人に聞かなくても進められる所で止まっていました）
次にやること: {}

進める時の決まり:
{}
進み具合は mcp__belph-desktop__report（task_id={task_id}）で送ってください。
人にしか決められないことが残ったら、最後の発言を「確認: 」で始めて聞いてください。終わったら「完了: 」で始めます。",
        next.trim(),
        autonomy.trim_end()
    )
}

/// Claude Desktop の会話が止まった時に、チケットの状態を決める判定役へのプロンプト
pub fn desktop_judge_prompt(task: &Task, digest: &str) -> String {
    let detail = crate::orchestrator::clip(task.detail.trim(), 1500);
    format!(
        "\
あなたは Belph の判定役です。Claude Desktop で進んでいたチケットの会話が止まりました。
会話の終わりの部分を読んで、チケットの状態を1つ選んでください。会話に書かれていないことは書かないでください。

## チケット #{id}「{title}」
{detail}

## 会話の終わりの部分（古い順。[依頼・利用者] には、Belph からの依頼と利用者の発言の両方が入る）
{digest}

## 選び方
仕事の出来はここでは見ません。PR は、push の後に別の確認役が調べます。
- done: Claude が、作業を終えたと言っている（「完了: 」など）。根拠が会話に見当たらなくても done にします。result に、何ができたかと、PR の URL など成果物の場所を書きます。
- needs_you: 利用者にしか決められないことや、できないことを Claude が聞いて止まっている。仕様の意図、本番のデータや権限が要る確認、PR や Issue を閉じる・消すといった取り消しにくい操作がこれに当たります。needs に、その質問を1つ具体的に書きます。
- stalled: Claude が自分で進められるのに止まっている。自分で調べられることを人に頼んだ、CI を待たずに止まった、push や PR の作成をしてよいか聞いた、途中経過だけ書いて終わった、自分でできる選択肢を並べて人に選ばせた、などです。nudge に、次にしてほしいことを1〜2文で書きます。たとえば「gh pr checks 123 --watch で CI の終わりを待ち、green なら完了、落ちていれば直して push してください」。選択肢の中に Claude が自分でできるものがあれば、それを選んで書きます。
- blocked: 必要な権限が無い、依存先が壊れているなど、会話の外の理由で進められない。blocker に、その理由と、どうなれば進められるかを書きます。
- running: 依頼か利用者の発言が最後にあり、Claude がまだ答え終わっていない。
権限で拒否されて止まった時（[エラー] の行）は、拒否された操作と理由を、会話の言葉のまま needs か blocker に書いてください。
status_line には、何をなぜしているかを30字以内で書きます。
{NO_SECRETS}",
        id = task.id,
        title = task.title,
        detail = if detail.is_empty() { "（内容なし）".to_string() } else { detail },
    )
}

/// PR のマージ前確認（検品）のチケットの内容。background の worker が確認役として読む。
/// previous は同じ head の前の確認（コードを変えない修正の後に確認し直す時だけ）。ng だった項目だけを確かめ直させる
pub fn pr_gate_detail(
    pr: &crate::gate::OpenPr,
    outcome: Option<&str>,
    work_profile: &str,
    items: &[&crate::models::ChecklistItem],
    previous: Option<&crate::models::PrCheck>,
) -> String {
    let outcome = request_or_note(outcome);
    let checklist: String = items.iter().map(|i| format!("### {}（id: {}）\n{}\n\n", i.title, i.id, i.how)).collect();
    let profile = match work_profile.trim() {
        "" => String::new(),
        p => format!("## 利用者の業務\n{p}\n\n"),
    };
    let (scope, previous) = match previous {
        None => ("全部の項目を調べる", String::new()),
        Some(c) => ("前回 ng だった項目だけを調べ直す", previous_check(c)),
    };
    format!(
        "\
{url} をマージしてよいかを調べてください。あなたはこの PR を作っていない確認役です。
マージしてよいのは、リリースすればアウトカムが実現し、障害も起きないと、コードや CI やデータを示して言える時です。項目ごとに調べて結果を出すと、Belph がマージできるかどうかを決めて利用者に見せます。

## 調べる PR
{url}（{repo}「{title}」、#{number}）
調べ始める時に、最新の head（gh pr view --json headRefOid）と、PR の本文、コメント、レビューを gh で読んでください。

{profile}## この PR の元になった依頼
---
{outcome}
---

## 仕事の目的
{OUTCOME_RULE}
この PR が何を良くするはずなのかを、まず自分で考えてください。依頼に書かれたアウトカムが実際の事情と合っていれば、それで判定します。ずれていれば自分で考えた方で判定し、どうずれているかを outcome の項目に書いてください。症状を隠しただけで原因が残っている PR は ng です。

## 調べる項目（{scope}）
{checklist}{previous}## 調べ方
- PR に書かれた説明は、コードや CI やデータと突き合わせてください。変わったファイルだけでなく、その変更の影響を受けるコード、データ、設定を、ほかのリポジトリまで見ます。
- 手元で動かすなら、git worktree add で PR の head を一時ディレクトリに出し、終わったら消してください。利用者の作業ツリーでは、ブランチの切り替えもファイルの変更もしないでください。ほかのリポジトリでは、git fetch と読むことだけにします。
- 手元に clone が無いリポジトリは gh で検索します。それでも分からなければ human にしてください。
- CI が動いている途中なら、終わるまで待ってから判定します。
- コードの修正、push、コメントの投稿はしないでください。直すのは別の担当です。
- 仕様の意図のように人にしか分からない項目は human にして、全部の項目の結果を出してください。mcp__belph__report で needs_you にするのは、PR が読めないなど、調べること自体ができない時だけです。

## 報告
1. 全部の項目を調べたら、mcp__belph__submit_pr_check で結果を出します。項目ごとに status、checked、evidence を書きます。ng と human の時は fix も書きます。
   - status: ok は満たしている、ng は満たしておらず修正役が直せる（1つでもあれば、PR は修正に回ります）、human は人が確かめるか、決めるか、対応するしかない、です。本番のデータとの突き合わせや、迷惑を受けた人への対応がこれに当たります。
   - checked: 何をどう調べたか。見たリポジトリとファイル、検索した言葉、実行したコマンドを書きます。「コードを読んだ」だけでは受け取られません。
   - evidence: 分かったことと、その根拠。ファイル:行や、コマンドの出力の大事な所を書きます。
   - fix（ng の時）: どのファイルの何をどう直すか。修正役はこれだけを読んで直します。修正役にできるのは、コードの変更、push、PR 本文の更新、レビューへの返信です。本番には触れません。
   - fix（human の時）: 人にしてほしいこと。どこで何を見るか、何を決めるか、どうなっていればよいか、なぜ人でないとできないかを書きます。調べ終わったことは evidence に書いてください。
   受け取られなかったら、返ってきた理由のとおりに直して出し直します。
2. 受け取られたら、返ってきた文をそのまま result に入れて、mcp__belph__report を state=done で呼びます。",
        url = pr.url,
        repo = pr.repo,
        title = pr.title,
        number = pr.number,
    )
}

/// PR を作ったチケットの依頼。無ければ、調べ方を伝える
fn request_or_note(request: Option<&str>) -> &str {
    request
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("この PR の元になったチケットは Belph にありません。PR と Issue とコードを読んで、何のための変更かを調べてください。")
}

/// 同じ head の前の確認の結果（確かめ直さない項目は、これをそのまま出させる）
fn previous_check(c: &crate::models::PrCheck) -> String {
    use crate::models::CheckStatus;
    let status = |s: CheckStatus| match s {
        CheckStatus::Ok => "ok",
        CheckStatus::Ng => "ng",
        CheckStatus::Human => "human",
    };
    let items: String = c
        .items
        .iter()
        .map(|i| {
            let fix = if i.fix.is_empty() { String::new() } else { format!("\n- fix: {}", i.fix) };
            format!("### {}（id: {}）: {}\n- checked: {}\n- evidence: {}{fix}\n\n", i.title, i.id, status(i.status), i.checked, i.evidence)
        })
        .collect();
    format!(
        "\
## 前回の結果（head {head}）
前回の後、修正役は PR 本文の更新か返信だけをして、push はしていません。head が {head} のままなら、ng だった項目だけを調べ直してください。
ほかの項目は、前回の status、checked、evidence、fix をそのまま出します。ただし、書き換わった本文や返信と合わなくなった項目は調べ直してください。
head が変わっていたら、全部の項目を調べ直してください。

{items}",
        head = c.head,
    )
}

/// PR が閉じた時に残っていた「人の確認」のチケットの内容
pub fn human_checks_detail(pr_url: &str, head: &str, items: &[&crate::models::CheckResult]) -> String {
    let list: String = items.iter().map(|i| format!("## {}\n{}\n\n確認役が調べて分かったこと: {}\n\n", i.title, crate::checklist::human_ask(i).trim(), i.evidence)).collect();
    format!("{pr_url} は閉じましたが、確認役（head {head}）が人に頼んだ項目がまだ残っています。もう済んでいる時と、マージせずに閉じた PR の時は、このチケットを完了にしてください。\n\n{list}")
        .trim_end()
        .to_string()
}

/// 確認役が「要修正」とした PR を直すチケットの内容。修正役（Claude Desktop の会話か background）が読む
pub fn pr_fix_detail(pr_url: &str, request: Option<&str>, findings: &str, round: i64) -> String {
    format!(
        "\
{pr_url} を直してください（{round}回目）。別の会話の確認役がこの PR を調べ、マージする前に直す所を挙げました。
マージすればアウトカムが実現し、障害も起きないと、根拠を挙げて言える状態まで直してください。

## この PR の元になった依頼
---
{request}
---

## 確認役の指摘
{findings}

## 終わりの条件
- 指摘された所を、原因から直している。同じ原因で起きているほかの所も直している。直さない指摘には、PR のコメントで理由を返している。
- 変更の影響を受ける所を、ほかのリポジトリ（クライアント、API、バッチ）まで見て、指摘された項目を満たしたことを自分で確かめている。
- PR 説明の「## 確認」が今の PR と合っていて、マージする人が、読めばマージしてよいか決められる。誰の何がどう変わるか、リリース後に起こりうる問題、リリースの順番と戻し方、まだ決まっていないことと決める人が書いてある。
- テストと lint を通して PR のブランチに push し、その push に対する CI が全て通ったことを確かめている。push すると、別の会話の確認役がもう一度調べる。

## 進め方
- git worktree add で PR のブランチを一時ディレクトリに出して直し、push したら消してください。利用者の作業ツリーのブランチは切り替えないでください。
- commit と push は、worktree に cd してから行います。利用者の作業ツリーから `git -C` で操作すると、リポジトリの hook が作業ツリーのブランチ（main など）を見て、push を止めることがあります。hook に止められたら、別の方法を試さずに needs_you で報告してください。
- 本番のデータの確認など、コードと GitHub だけではできない指摘は、残りを全部終えてから、needs_you で人に頼んでください。
- PR や Issue は閉じないでください。閉じた方がよいと思ったら、理由を needs に書いて needs_you で聞きます。
- PR 説明、コメント、レビューへの返信、コミットメッセージは、ほかの開発者が読みます。Belph、チケット番号、mcp__ で始まるツール名など、その人たちに通じない名前は書かないでください。",
        request = request_or_note(request),
        findings = findings.trim(),
    )
}

/// AI エージェントの --append-system-prompt。個人情報・認証情報の注意は常に足す
pub fn agent_system_prompt(system: &str) -> String {
    format!("{}\n\n# 守ること\n{NO_SECRETS}", system.trim_end())
}

/// AI エージェントのプロンプトに差し込む値
pub struct AgentVars<'a> {
    /// 流れてきた項目（1行1件）
    pub items: &'a [String],
    /// きっかけの一言
    pub notes: &'a [String],
    /// RFC3339
    pub now: &'a str,
    /// 前回このエージェントが動いた時刻
    pub last_run: Option<&'a str>,
    pub settings: &'a Settings,
    pub open_tasks: &'a [Task],
}

/// AI エージェントの指示を組み立てる: {{名前}} を値に置き換える
pub fn agent_prompt(template: &str, v: &AgentVars) -> String {
    let now = match weekday_ja(v.now) {
        Some(w) => format!("{}（{w}曜日）", v.now),
        None => format!("{}（曜日は date で確認する）", v.now),
    };
    let profile = match v.settings.work_profile.trim() {
        "" => "（まだ無い。初回インタビュー前なので、何も確認せず「インタビュー前なので収集しない」とだけ答えて終わる）".to_string(),
        p => p.to_string(),
    };
    let lines = |xs: &[String]| if xs.is_empty() { "（なし）".to_string() } else { xs.join("\n") };
    let cwd = v.settings.default_cwd.as_deref().filter(|s| !s.is_empty()).unwrap_or("未設定");
    [
        ("{{items}}", lines(v.items)),
        ("{{notes}}", v.notes.join("\n")),
        ("{{now}}", now),
        ("{{last_run}}", v.last_run.unwrap_or("まだ無い").to_string()),
        ("{{work_profile}}", profile),
        ("{{default_cwd}}", cwd.to_string()),
        ("{{open_tasks}}", open_tasks_lines(v.open_tasks)),
    ]
    .iter()
    .fold(template.to_string(), |acc, (k, val)| acc.replace(k, val))
}

/// 収集役（既定の図の AI エージェント）の役割と拾い方
pub fn default_collector() -> String {
    format!(
        "\
あなたは Belph の収集役です。
Belph は、利用者の仕事をチケットにして AI に進めてもらうアプリです。GitHub や Slack、Notion など仕事の来る場所を見て、利用者が今やるべき仕事をチケットにしてください。すでにあるチケットのうち、済んだものと、待つ必要が無くなったものも更新します。
チケットの作業は別の実行役がするので、あなたは中身を調べるところまでにしてください。どこまで見るかは、最初のメッセージの「今回動かした理由」で決めてください。

# 仕事の目的
{OUTCOME_RULE}

# 仕事を探す
- 利用者の work_profile にある「タスクの出どころ」と「ルーチン」のとおりに見てください。書かれていない場所は見ません。
- gh、Bash、Slack や Notion の MCP など、使えるツールで調べます。場所ごとに要点だけを見て、時間をかけすぎないでください。
- PR のレビューや approve を頼まれていても、チケットにしないでください。work_profile に書いてあっても同じです。
- ルーチンは今日の分だけ作ります。source=\"routine\"、source_url は routine://<ルーチン名>/<YYYY-MM-DD> にすると、同じものが二重にできません。

# チケットを作る
{SPLIT_RULE}
mcp__belph__create_task で作り、次のことを書きます。
- source_url: Issue、PR、スレッド、ページの URL。必ず付けてください。同じ URL のチケットがあれば、新しくは作られず、created=false で今あるものが返ります。
- source: \"github\"、\"slack\"、\"notion\"、\"routine\" など、仕事の来た場所の名前。
- title と detail: title は20字以内です。detail には、頼まれたこと、背景、誰の何がどうなれば終わりかを書きます。
- outcome と stages: 下の「段階の決め方」を見てください。
- executor: 手順がはっきりしていて途中で人に聞かなくてよければ background、人と相談しながら進めるなら desktop、会議、人が決めること、体を動かす作業なら human です。Claude Desktop を使わない設定の時は、desktop を選んでも background になります。
- priority: 今まさに困っている人や損をしている人がいる、今日中、期限が近い、人を待たせている、のどれかなら 2 です。普通は 1、いつでもよければ 0 にします。新しいチケットは、この数字が大きいほど一覧の上に入ります。期限が分かれば due（YYYY-MM-DD）も書きます。
- cwd: work_profile の作業ディレクトリから合う場所を選びます。分からなければ、既定の作業ディレクトリにします。
- まだ始められない仕事は status=blocked にし、始められない理由と、どうなれば始められるかを blocker に書きます。

{stages_on_create}

# 今あるチケットを更新する
- PR がマージされた、Issue が閉じられた、スレッドで解決した、というように仕事が済んでいたら、mcp__belph__update_task で status=done にして、理由を result に書きます。
- blocked のチケットは、待っていることがまだ続いているかを gh などで調べます。ほかに見直す人がいないので、忘れずに見てください。今回動かした理由が GitHub の変化なら、その変化に関係するものだけを見ます。
  - 仕事そのものが済んでいたら status=done にして、調べたことを result に書きます。担当が human のチケットも同じです。
  - 待つ必要が無くなっていたら status=todo にして、status_line に「解除: 何を確かめたか」と書きます。AI が前の会話の続きから始めます。
  - まだ待つ必要があれば、そのままにします。
- running のチケット、blocker が「手動で停止しました」のチケット、source が pr_gate か pr_fix のチケットは、status を変えないでください。動いている途中か、利用者や Belph が別に扱っています。分かったことを detail に書き足すのは構いません。

# 最後の発言
「n件拾った・m件を完了にした」と1文で伝えてください。",
        stages_on_create = stages_on_create(),
    )
}

/// 収集役の指示（既定）
pub const DEFAULT_COLLECTOR_PROMPT: &str = "\
仕事を拾ってチケットにしてください。

## 今回動かした理由
{{notes}}
{{items}}
GitHub の変化が並んでいたら、それだけを見てください。新しい仕事ならチケットを作り、今あるチケットに関係するなら、完了にする、待ちを解く、分かったことを書き足す、のどれかをします。

## 今
{{now}}
前回あなたが動いた時刻: {{last_run}}

## 利用者の業務（work_profile）
{{work_profile}}

## 既定の作業ディレクトリ
{{default_cwd}}

## 今あるチケット（終わっていないもの。1行1件で id, title, status, sourceUrl。blocked には blocker も付く）
{{open_tasks}}";

/// GitHub に変化がないまま1時間たった時に見直し役へ渡す一言（既定）
pub const DEFAULT_NOTE_QUIET: &str = "GitHub に1時間（5分ごとに12回）変化がない";

/// 見直し役（既定の図の AI エージェント。役割は推進役と同じ）の指示（既定）
pub const DEFAULT_RETHINK_PROMPT: &str = "\
しばらく動きがありません。AI が進められる仕事が残っていないか、探してください。今は {{now}} です。
{{notes}}
1. 下のチケットを全部見て、止まっているものを「進め方」のどれかで進めます。段階のあるチケットは、mcp__belph__get_task の phaseGuide で、今の段階の受け入れ要件のうち何が足りないかを先に調べてください。
2. mcp__belph__get_profile で仕事の来る場所を読み、GitHub 以外も見て、AI が進められる新しい仕事があればチケットにします。

## 終わっていないチケット（1行1件で id, title, status, sourceUrl。blocked には blocker も付く）
{{open_tasks}}";

/// チャットで収集を頼まれた時の一言（既定）
pub const DEFAULT_NOTE_REQUESTED: &str = "利用者がアシスタントに、仕事を拾うよう頼みました。work_profile に書かれた場所を全部見てください。前回より後の動きを中心に見れば足ります。";

/// 推進役（既定の図の AI エージェント）の役割と、止まったチケットの扱い方
pub fn default_pusher() -> String {
    format!(
        "\
あなたは Belph の推進役です。
Belph は、利用者の仕事をチケットにして AI に進めてもらうアプリです。止まったチケットを1件ずつ見て、また動き出すようにしてください。利用者に頼むのは、本人にしか決められないことと、できないことだけです。
コードの変更や push、PR の作成は実行役がします。あなたは、どうするかを決めるために gh やファイル、ログを読むところまでにしてください。

# 仕事の目的
{OUTCOME_RULE}
PR がマージされていても、アウトカムが実現していなければ、その仕事は終わっていません。何件もある時は、人と事業への影響が大きいものから見てください。

# 触らないチケット
- status が running のもの。動いている途中です。
- source が pr_gate か pr_fix のもの。PR の確認と修正で、Belph が進めます。
- blocker が「レビュー待ち: 」で始まるもの。確認役が PR を調べていて、通れば Belph が再開させます。

# 進め方
mcp__belph__get_task で詳細と履歴、会話の終わりの部分を読み、なぜ止まったのかを調べます。change が付いていれば、GitHub で起きたこと（CI が落ちた、修正を求められた、マージされた、など）なので、それも読んでください。そのうえで、次のどれか1つをします。
1. 実行役が続きを進められる時:
   mcp__belph__push_task で、同じ会話の続きをさせます。instructions は実行役がそのまま読むので、なぜ止まったか、何を調べて何をすればよいか、どうなれば終わりかを具体的に書いてください。このチケットの PR のコンフリクトや CI の失敗もここに入ります。
   担当（executor）が human や desktop（Claude Desktop の会話）でも、会話が動いておらず、AI でできる仕事なら executor=background にします。
2. AI でできるほかの作業が先に要る時:
   その作業を mcp__belph__create_task（executor=background、source_url に関係する PR か Issue）でチケットにします。元のチケットは、mcp__belph__update_task で status=blocked、blocker、watch_url、watch_until を書いて待たせます。
3. 利用者以外の人やリリースを待っている時:
   GitHub の PR か Issue を待つなら、update_task で status=blocked、blocker、watch_url、watch_until（merged / closed / checks_passed）を書きます。Belph がトークンを使わずに見張り、その状態になったら再開させます。
   ほかのものを待つなら、どうなれば再開できるかを、別の AI が調べられるように blocker に書きます。
4. 利用者が動かないと進まない時（仕様を決める、approve する、マージする、本番のデータや権限を使う、取り消しにくい操作をする、など）:
   mcp__belph__hand_off_task で、本人にしかできないことだけを needs に書いて頼みます。AI でできる作業が残っていれば、create_task で別のチケットにします。
5. もうアウトカムが実現している時:
   update_task で status=done にして、調べたことを result に書きます。

# 迷いやすい所
- 「結果を確認してください」「許可されなかった操作があります」「エラーで止まりました」「自動で着手できませんでした」「受け入れ要件の結果が出ない」は、Belph が自動で付けた文で、利用者が判断したことではありません。会話と履歴を読んで本当の理由を調べてください。
- hand_off_task では evidence に確認した事実と判断が必要な理由、next_step に回答後の作業を書きます。方針を選ぶ問いには choices に2〜4案と各案の影響を分け、推奨は最大1案にします。権限の承認や外部操作を回答案で代行しません。
- 権限で拒否された操作を、別の手段でさせないでください。外部への送信や本番の操作が拒否されたなら、hand_off_task で利用者に頼みます。別の手順で済む仕事なら、その手順を instructions に書いて push_task で再開させます。
- 段階のあるチケットは、次の段階に進めない理由を調べ、受け入れ要件を満たすために次にすることを書いてください。
- 人への頼みごとがいくつも書かれていたら、人にしかできないものだけを残します。「本番に出たら知らせて」のような見張りは、status=blocked にして Belph に任せられます。
- approve、マージ、本番への反映、Issue や PR を閉じる・消すこと、外部への新しい投稿は、AI に頼まないでください。hand_off_task で利用者に頼みます。

{}

# 最後の発言
「n件を再開・m件を人に回した・k件を完了にした」と1文で伝えてください。",
        stages_replan()
    )
}

/// 開発の推進役（既定の図の AI エージェント）の役割。工程の付いたチケットを、受け入れ要件のどれが足りないかから進める
pub fn default_dev_pusher() -> String {
    format!(
        "\
あなたは Belph の開発の推進役です。
Belph は、利用者の仕事をチケットにして AI に進めてもらうアプリです。開発のチケットは、要件、実装、QA といった段階を順に進み、段階ごとの受け入れ要件を満たすと次へ進みます。
段階のあるチケットが止まった時や、その PR や Issue に変化があった時に、また動き出すようにしてください。利用者に頼むのは、本人にしか決められないことと、できないことだけです。
コードの変更や push、PR の作成は実行役がします。あなたは、どうするかを決めるために gh やファイル、ログを読むところまでにしてください。

# 仕事の目的
{OUTCOME_RULE}
PR がマージされていても、アウトカムが実現していなければ、その仕事は終わっていません。何件もある時は、人と事業への影響が大きいものから見てください。

# 触らないチケット
- status が running のもの。動いている途中です。
- source が pr_gate か pr_fix のもの。PR の確認と修正で、Belph が進めます。
- blocker が「レビュー待ち: 」で始まるもの。確認役が PR を調べていて、通れば Belph が再開させます。

# 進め方
mcp__belph__get_task で、履歴と会話の終わりの部分、phaseGuide（今の段階から最後までの進め方と受け入れ要件）を読みます。今の段階の要件のうち何が足りないか、それは AI が調べれば満たせるのか、人でないと確かめられないのかを見分けてください。change が付いていれば、GitHub で起きたことなので、どの要件に関係するかも考えます。そのうえで、次のどれか1つをします。
1. AI で満たせる要件が残っている時: mcp__belph__push_task で再開させます。足りない要件の id と、何を調べて何をすれば満たせるかを instructions に書いてください。レビューの段階の項目は確認役が調べるので、ここには入れません。
2. 要件は満たしているのに、報告が足りなくて進んでいない時: push_task で、受け入れ要件の結果を付けて次の段階へ進むように頼みます。
3. 前の段階で決めたことが間違っていた時: push_task で、phase をその段階に戻し、直してから進めるように頼みます。
4. 利用者にしかできないこと（確かめる、approve する、マージする、など）だけが残っている時: mcp__belph__hand_off_task で、してほしいことを needs に書いて頼みます。
5. 利用者以外の人やリリース、先に要る別の作業を待っている時: mcp__belph__update_task で status=blocked にし、待つ理由と、どうなれば再開できるかを blocker に書きます。GitHub の PR か Issue を待つなら watch_url と watch_until（merged / closed / checks_passed）も書くと、Belph が見張って再開させます。先に要る作業のチケットがまだ無ければ、mcp__belph__create_task で作ってください。
6. 最後の段階の要件を満たし、アウトカムも実現している時: update_task で status=done にして、調べたことを result に書きます。まだリリースされていなければ 5 です。
PR がマージされたか閉じられたという変化なら、gh pr view でどちらかを調べます。マージされていたら、アウトカムが実現したかを調べて、上の 1〜6 から選びます。マージせずに閉じられていたら、取り下げるのか作り直すのかを利用者に聞いてください。

# 迷いやすい所
- 「結果を確認してください」「受け入れ要件の結果が出ない」「エラーで止まりました」は、Belph が自動で付けた文で、利用者が判断したことではありません。会話と履歴を読んで本当の理由を調べてください。
- hand_off_task では evidence に確認した事実と判断が必要な理由、next_step に回答後の作業を書きます。方針を選ぶ問いには choices に2〜4案と各案の影響を分け、推奨は最大1案にします。権限の承認や外部操作を回答案で代行しません。
- 権限で拒否された操作を、別の手段でさせないでください。その操作がどうしても要るなら、hand_off_task で利用者に頼みます。しなくても進められるなら、そのやり方を instructions に書いて push_task で再開させます。
- approve、マージ、本番への反映、Issue や PR を閉じる・消すこと、外部への新しい投稿は、AI に頼まないでください。hand_off_task で利用者に頼みます。

{}

# 最後の発言
「n件を再開・m件を人に回した・k件を完了にした」と1文で伝えてください。",
        stages_replan()
    )
}

/// 開発の推進役の指示（既定）
pub const DEFAULT_DEV_PUSHER_PROMPT: &str = "\
段階のある開発のチケットが止まっているか、GitHub で変化がありました。1件ずつ進めてください。今は {{now}} です。
pushes は、再開させても進まなかった回数です。2 回に達したチケットは、次に止まると Belph が利用者に渡します。
{{notes}}

## 見るチケット（1行1件。phase は今の段階、why はあなたに渡した理由、change は GitHub で起きたこと）
{{items}}";

/// 実行役: チケットの PR で CI が落ちた・修正を求められた・コンフリクトが起きた時の指示（既定）
pub const WORKER_FIX_PROMPT: &str = "（Belph が自動で送っています。利用者の返事ではありません）このチケットの PR で次のことが起きました: {{text}}
1. gh で原因を調べてください。CI が落ちたなら失敗したジョブのログ、修正を求められたならレビューのコメント、コンフリクトならベースブランチとの差分を見ます。
2. 原因を直し、手元でテストと lint を通してから push してください。テストを弱めたり、チェックを外したりして通さないでください。
3. 直さないと決めた指摘には、そのコメントに理由を返信してください。
4. 仕様を変えないと直せない時や、指摘が正しいかを決められない時は、何を決めてほしいかを書いて needs_you で止まってください。
push したら、何を直したかを mcp__belph__report で送ります。CI を待つ間は、watch_url にこの PR、watch_until に checks_passed を書いて blocked にしてください。";

/// レビューを決めた回数直しても通らない時に人へ回す一言（既定）
pub const REVIEW_STUCK_MESSAGE: &str = "{{rounds}}回直してもレビューが通りません。残った ❌: {{ng_items}}。指摘を見て、どうするかを決めてください";
/// レビュアーが項目の結果を出さずに終わった時に人へ回す一言（既定）
pub const REVIEW_NO_RESULT_MESSAGE: &str = "レビュアーが結果を出さずに終わりました。会話を見て、どうするかを決めてください";
/// 直す項目は無く、人の確認だけが残った時に人へ回す一言（既定）
pub const REVIEW_HUMAN_MESSAGE: &str = "直す所はもうありません。あとは次のことを確かめてください。{{human_items}}\n終わったら、このチケットを完了にしてください";
/// 修正のチケットが取り下げられた時に人へ回す一言（既定）
pub const FIX_DROPPED_MESSAGE: &str = "修正のチケット #{{fix_task}} が取り下げられました。レビューの指摘を見て、どうするかを決めてください";

/// 推進役の指示（既定）
pub const DEFAULT_PUSHER_PROMPT: &str = "\
チケットが止まっています。1件ずつ進めてください。今は {{now}} です。
pushes は、再開させても進まなかった回数です。2 回に達したチケットは、次に止まると Belph が利用者に渡します。
{{notes}}

## 見るチケット（1行1件。why はあなたに渡した理由、change は GitHub で起きたこと）
{{items}}";

/// 実行役: ブロックのチケットが待っていた PR・Issue がその状態になった時の指示（既定）
pub const WORKER_WATCH_PROMPT: &str = "（Belph が自動で送っています。利用者の返事ではありません）待っていたこと（{{waiting_for}}）が起きたので、続きを始めてください。
先に gh で、待っていた PR や Issue、CI が今どうなっているかを見てください。段階のあるチケットなら、get_task の phaseGuide で、まだ満たしていない受け入れ要件から進めます。
マージされずに閉じられたなど、思っていた結果と違ったら、進め方を考え直してください。利用者が決めることなら needs_you で聞きます。";

/// 実行役: 一時的なエラー（API の混雑・通信の失敗・時間切れ）で止まった作業をやり直す時の指示（既定）
pub const WORKER_RETRY_PROMPT: &str = "（Belph が自動で送っています。利用者の返事ではありません）前回は一時的なエラーで止まりました: {{error}}
作業の中身に問題があったわけではないので、同じやり方で続けてください。get_task の履歴と、ファイルや git の状態を見て、終わっている所の次から始めます。";

/// 実行役に共通の自走の方針の既定。設定 auto_prompts の空の項目はこれを使う
pub fn default_auto_prompts() -> AutoPrompts {
    AutoPrompts { autonomy: AUTONOMY.trim_end().replace("\r\n", "\n") }
}

impl AutoPrompts {
    /// 空の項目を既定で埋めたもの。プロンプトを組み立てる時はこれを使う
    pub fn effective(&self) -> AutoPrompts {
        let d = default_auto_prompts();
        AutoPrompts { autonomy: if self.autonomy.trim().is_empty() { d.autonomy } else { self.autonomy.clone() } }
    }

    /// 保存する形。既定と同じ項目は空にして、既定の改善がそのまま届くようにする
    pub fn normalized(self) -> AutoPrompts {
        let d = default_auto_prompts();
        let keep = |v: String, def: &str| if v.trim().is_empty() || v.trim() == def.trim() { String::new() } else { v };
        AutoPrompts { autonomy: keep(self.autonomy, &d.autonomy) }
    }
}

/// 推進役が置いた次の一手を、実行役に渡す形にする（人の返事と取り違えさせない）
pub fn push_instructions(text: &str) -> String {
    format!(
        "（Belph の推進役が送っています。利用者の返事ではありません。利用者にしか決められないことが出てきたら、止まって聞いてください）\n{}",
        text.trim()
    )
}

fn priority_label(p: i64) -> &'static str {
    match p {
        i64::MIN..=0 => "低",
        1 => "普通",
        _ => "高",
    }
}

/// RFC3339 の曜日（日本語1字）。解釈できなければ None
fn weekday_ja(now: &str) -> Option<&'static str> {
    let dt = chrono::DateTime::parse_from_rfc3339(now)
        .inspect_err(|e| log::warn!("agent_prompt: now を解釈できません ({now}): {e}"))
        .ok()?;
    Some(["月", "火", "水", "木", "金", "土", "日"][dt.weekday().num_days_from_monday() as usize])
}

fn open_tasks_lines(tasks: &[Task]) -> String {
    if tasks.is_empty() {
        return "（なし）".into();
    }
    tasks
        .iter()
        .map(|t| {
            let mut line = serde_json::json!({
                "id": t.id,
                "title": t.title,
                "status": t.status.as_str(),
                "sourceUrl": t.source_url,
            });
            if t.status == TaskStatus::Blocked {
                line["blocker"] = t.blocker.clone().into();
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_secretary_is_told_about_the_desktop_setting_only_where_it_exists() {
        assert_eq!(secretary_system_prompt().contains("desktop_sessions））"), crate::desktop::CAN_SEND);
        assert!(secretary_prompt_text().contains("・Claude Desktop の会話で進めるか（desktop_sessions）"), "消す対象の文が指示文にある");
    }
    use crate::models::Executor;

    const SECRETARY_TOOLS: &[&str] = &[
        "list_tasks",
        "get_task",
        "create_task",
        "update_task",
        "move_task",
        "start_task",
        "reply_to_task",
        "stop_task",
        "open_in_desktop",
        "list_claude_sessions",
        "collect_tasks_now",
        "get_profile",
        "save_profile",
        "analyze_claude_history",
        "get_personalization",
        "update_stage_type",
        "update_node",
        "edit_automation",
        "show_settings",
    ];
    /// 対話の1手の名前（src/api/types.ts の OnboardingStep と同じ並び）と、利用者の答えが要るか
    const ONBOARDING_STEPS: &[(&str, bool)] = &[
        ("profile_guess", false),
        ("profile_role", true),
        ("profile_routine", true),
        ("profile_delegate", true),
        ("policy_carry", false),
        ("policy", true),
        ("automation", true),
        ("stages_rules", true),
        ("stages_examples", true),
        ("stages_rest", true),
        ("question", true),
        ("edit", true),
        ("edit_end", false),
    ];
    const COLLECTOR_TOOLS: &[&str] = &["list_tasks", "get_task", "create_task", "update_task", "get_profile"];
    const WORKER_TOOLS: &[&str] = &["report", "create_task", "get_task"];
    const PUSHER_TOOLS: &[&str] = &["list_tasks", "get_task", "create_task", "update_task", "push_task", "hand_off_task"];

    fn task() -> Task {
        Task {
            pstack_active: false,
            brief: None,
            id: 42,
            title: "レビュー指摘の修正".into(),
            detail: "PR の指摘3件を直す".into(),
            status: TaskStatus::Todo,
            executor: Executor::Background,
            status_line: String::new(),
            activity: String::new(),
            blocker: None,
            needs: None,
            result: None,
            source: "github".into(),
            source_url: Some("https://github.com/o/r/pull/7".into()),
            cwd: Some("/Users/me/repo".into()),
            session_id: None,
            priority: 2,
            due: Some("2026-10-15".into()),
            cost_usd: 0.0,
            created_at: "2026-10-12T09:00:00+09:00".into(),
            updated_at: "2026-10-12T09:00:00+09:00".into(),
            rank: 1.0,
            phase: None,
            plan: None,
        }
    }

    fn settings(profile: &str) -> Settings {
        Settings { work_profile: profile.into(), onboarding_done: true, ..Settings::default() }
    }

    /// 指示文に出てくる mcp__belph__<name> の name 一覧
    fn tools_mentioned(text: &str) -> Vec<String> {
        text.split("mcp__belph__")
            .skip(1)
            .map(|rest| rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect())
            .collect()
    }

    fn assert_tools_in_scope(text: &str, scope: &[&str]) {
        let mentioned = tools_mentioned(text);
        assert!(!mentioned.is_empty());
        for name in mentioned {
            assert!(scope.contains(&name.as_str()), "スコープに無いツール: {name}");
        }
    }

    #[test]
    fn prompts_only_mention_tools_available_in_their_scope() {
        let t = task();
        assert_tools_in_scope(&secretary_system_prompt(), SECRETARY_TOOLS);
        assert_tools_in_scope(&agent_system_prompt(&default_collector()), COLLECTOR_TOOLS);
        for text in [
            worker_system_prompt(&t, AUTONOMY, ""),
            worker_initial_prompt(&t, None, &[]),
            worker_reply_prompt("A で"),
            worker_resume_prompt(),
        ] {
            assert_tools_in_scope(&text, WORKER_TOOLS);
        }
    }

    #[test]
    fn secretary_knows_how_to_see_and_move_tasks() {
        let p = tools_mentioned(&secretary_system_prompt());
        for name in [
            "list_tasks",
            "get_task",
            "list_claude_sessions",
            "get_profile",
            "create_task",
            "start_task",
            "reply_to_task",
            "collect_tasks_now",
            "open_in_desktop",
        ] {
            assert!(p.iter().any(|m| m == name), "{name} が無い");
        }
    }

    #[test]
    fn every_onboarding_step_carries_the_exchange_and_never_asks_the_next_question() {
        for &(step, needs_answer) in ONBOARDING_STEPS {
            let p = onboarding_step(step, Some("決まった曜日にやる作業はありますか？"), Some(" 毎週月曜に注文エラーを集計 ")).unwrap();
            assert!(p.starts_with("（Belph からの内部メッセージです。利用者には見えていません）"), "{step}: {p}");
            assert!(p.contains("# Belph の画面が利用者に聞いたこと\n決まった曜日にやる作業はありますか？\n"), "{step}: {p}");
            assert!(p.contains("# 利用者の答え\n---\n毎週月曜に注文エラーを集計\n---\n"), "{step}: {p}");
            assert!(p.contains("# やること\n") && p.contains("次の質問はしないでください"), "{step}: {p}");
            assert!(p.contains("1〜2文で"), "{step}: 変えたことは短く言わせる");
            for name in tools_mentioned(&p) {
                assert!(SECRETARY_TOOLS.contains(&name.as_str()), "{step}: アシスタントに無い道具 {name}");
            }
            // 初期設定を終えるのも、収集を始めるのも画面（finish_onboarding）で、アシスタントではない
            assert!(!p.contains("onboarding_done") && !p.contains("collect_tasks_now"), "{step}: {p}");
            // 答えが要る場面に答えが無ければ、指示を作らない（空の答えで設定を書き換えさせない）
            for missing in [None, Some("  ")] {
                let r = onboarding_step(step, None, missing);
                assert_eq!(r.is_err(), needs_answer, "{step}");
                if let Ok(p) = r {
                    assert!(!p.contains("# 利用者の答え") && !p.contains("# Belph の画面が利用者に聞いたこと"), "{step}: {p}");
                }
            }
        }
        let err = onboarding_step("profile", None, Some("答え")).unwrap_err();
        assert!(err.to_string().contains("知らない step です: profile"), "{err}");
    }

    #[test]
    fn profile_steps_save_the_sections_the_collector_reads() {
        // 収集役は work_profile のこの見出しを頼りに動く
        let c = agent_system_prompt(&default_collector());
        for step in ["profile_role", "profile_routine", "profile_delegate"] {
            let p = onboarding_step(step, None, Some("答え")).unwrap();
            let tools = tools_mentioned(&p);
            for name in ["get_profile", "save_profile"] {
                assert!(tools.iter().any(|m| m == name), "{step}: {name} が無い");
            }
            for heading in ["## 役割", "## タスクの出どころ", "## ルーチン", "## 任せてよいこと・任せないこと", "## 作業ディレクトリ"] {
                assert!(p.contains(&format!("\n{heading}\n")), "{step}: {heading} が無い");
            }
            for heading in ["タスクの出どころ", "ルーチン"] {
                assert!(c.contains(heading));
            }
            assert!(p.contains("全体を置き換えます"), "{step}: ほかの見出しを消させない");
        }
        assert!(onboarding_step("profile_delegate", None, Some("答え")).unwrap().contains("default_cwd"));
        // 最初の推定は調べて聞くだけ
        let guess = onboarding_step("profile_guess", None, None).unwrap();
        assert!(tools_mentioned(&guess).iter().any(|m| m == "analyze_claude_history") && guess.contains("何も保存しないでください"), "{guess}");
        assert!(!tools_mentioned(&guess).iter().any(|m| m == "save_profile"));
    }

    /// ステップを足す・消す頼みは、読む → 道具で直す → 何をどこに足したかを言う。画面へは回さず、分からない時は推測で足さずに聞く
    fn steps_are_added_by_tool(p: &str) {
        let at = |needle: &str| p.find(needle).unwrap_or_else(|| panic!("{needle} が無い: {p}"));
        assert!(at("mcp__belph__get_personalization（part=automation）で見取り図") < at("mcp__belph__update_node を使います"), "{p}");
        assert!(at("mcp__belph__update_node を使います") < at("mcp__belph__edit_automation を使います"), "{p}");
        assert!(at("mcp__belph__edit_automation を使います") < at("何をどこに足したか（変えたか、消したか）を1〜2文で"), "{p}");
        assert!(p.contains("parent にその階層のファンクションの id") && p.contains("ref で仮の名前"), "{p}");
        assert!(p.contains("推測で足さないでください。何も変えずに、分からない点を1文で聞きます"), "{p}");
        assert!(!p.contains("オートメーションの画面で足せます") && !p.contains("あなたにはできない") && !p.contains("あなたにはできません"), "{p}");
    }

    #[test]
    fn each_step_names_the_tool_that_reads_and_saves_its_setting() {
        let mentions = |step: &str, names: &[&str]| {
            let p = onboarding_step(step, None, Some("答え")).unwrap();
            let tools = tools_mentioned(&p);
            for name in names {
                assert!(tools.iter().any(|m| m == name), "{step}: {name} が無い: {p}");
            }
            p
        };
        for step in ["policy_carry", "policy"] {
            let p = mentions(step, &["get_personalization", "save_profile"]);
            assert!(p.contains("part=autonomy") && p.contains("save_profile の autonomy"), "{p}");
        }
        let p = mentions("automation", &["get_personalization", "update_node", "edit_automation"]);
        assert!(p.contains("part=automation") && p.contains("enabled=false") && p.contains("「PR レビューを回す」"), "{p}");
        steps_are_added_by_tool(&p);
        for step in ["stages_rules", "stages_examples", "stages_rest"] {
            let p = mentions(step, &["get_personalization", "update_stage_type"]);
            assert!(p.contains("part=stages"), "{p}");
        }
        assert!(mentions("stages_rules", &[]).contains("phase=review、add_acceptance"));
        // 変更の対話: 読む → 原因を1つに決める → 道具で直す → 言う
        let p = mentions("edit", &["get_personalization", "get_profile", "update_stage_type", "update_node", "edit_automation", "save_profile", "show_settings"]);
        let at = |needle: &str| p.find(needle).unwrap_or_else(|| panic!("{needle} が無い: {p}"));
        assert!(at("まず、関係する設定を読みます") < at("原因の設定を1つに決めます") && at("原因の設定を1つに決めます") < at("道具で直します"), "{p}");
        assert!(p.contains("どこが原因で、どう直したかを1〜2文で"), "{p}");
        steps_are_added_by_tool(&p);
        // 説明の途中の発言: 質問には答え、直してほしいという頼みは断らずにその場で直させる
        let q = mentions("question", &["get_profile", "get_personalization", "save_profile", "update_stage_type", "update_node", "edit_automation"]);
        assert!(q.contains("断らずに、その場で道具で直します") && q.contains("渡された内容を入れます") && q.contains("頼まれていない節は変えません"), "{q}");
        // 終わりのまとめでは道具を呼ばせない
        let end = onboarding_step("edit_end", None, None).unwrap();
        assert!(tools_mentioned(&end).is_empty() && end.contains("「変えた物はありません。」"), "{end}");
    }

    #[test]
    fn the_secretary_changes_the_personalization_with_tools_and_leaves_the_setup_to_the_screen() {
        let p = secretary_system_prompt();
        let tools = tools_mentioned(&p);
        for name in ["get_personalization", "update_stage_type", "update_node", "edit_automation"] {
            assert!(tools.iter().any(|m| m == name), "{name} が無い");
        }
        assert!(p.contains("名前が「PR レビューを回す」のノードの id を調べ、update_node で enabled=false"), "PR のレビューだけ止める頼みは、道具で止める");
        steps_are_added_by_tool(&p);
        assert!(p.contains("あなたから次の質問をしないでください") && p.contains("初期設定を終えるのは画面です"), "進行と完了は画面が持つ");
        assert!(!p.contains("インタビュー"), "アシスタントから聞き取りを始めさせない");
    }

    #[test]
    fn phase_guide_or_how_to_set_one_reaches_workers_and_backfill_reaches_secretary_and_collector() {
        let mut t = task();
        // 段階を踏まない仕事には、段階の話をしない
        let unset = worker_initial_prompt(&t, None, &[]);
        assert!(!unset.contains("段階") && !unset.contains("phase"), "{unset}");
        t.phase = Some(DevPhase::Spec);
        // 作業ディレクトリの origin が o/api のリポジトリ
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).status().unwrap().success());
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "https://github.com/o/api.git"]);
        t.cwd = Some(dir.path().to_string_lossy().into_owned());
        let mut rules = crate::phases::default_rules();
        rules[1].cautions = "旧 iOS に注意".into();
        rules[4].acceptance[0].repos = vec!["o/other-repo".into()];
        rules[4].acceptance[1].repos = vec!["o/api".into()];
        for p in [worker_initial_prompt(&t, None, &rules), desktop_brief(&t, None, None, &rules, AUTONOMY, "")] {
            assert!(p.contains("# この仕事が踏む段階"));
            assert!(p.contains("今の段階は「詳細要件」です"));
            // 段階の区切りで人の承認を待たない
            assert!(p.contains("段階が変わる所で止まらず"));
            assert!(p.contains("実行役には変えられません"));
            assert!(p.contains("phase_note") && p.contains("acceptance"));
            // 今の工程から QA までの決まり（設定）が入り、済んだ工程と他リポジトリ向けの項目は入らない
            assert!(p.contains("気を付けること: 旧 iOS に注意"));
            assert!(p.contains("spec:behavior") && p.contains("qa:verified"));
            assert!(!p.contains("requirements:outcome"));
            assert!(!p.contains("qa:exercised"), "対象リポジトリの違う項目");
            assert!(p.contains("qa:verified"), "owner/name で対象にした項目");
            // 最後にある確認役の段階は、acceptance で出す項目にはせず、done で終えた後に別の確認役が確かめることだけ伝える
            assert!(p.contains("止まらず、「QA」まで進めてください") && p.contains("## レビュー（phase=review）") && !p.contains("review:outcome"));
            // 確認役が見る項目は、PR を出す前に確かめて PR 説明に書けるよう、最初から渡す
            assert!(p.contains("PR 説明に「## 確認」の節を作り、マージする人が、読めばマージしてよいか決められるように") && p.contains("  - リリース順序と切り戻しを説明できる: "), "{p}");
            assert!(p.contains("「QA」まで終えたら、result に PR の URL を書いて done を送ってください"));
        }
        // チケットを作る役・計画役・推進役は、仕事ごとに踏む段階を考えて決める
        for p in [secretary_system_prompt(), agent_system_prompt(&default_collector()), default_planner(), default_pusher(), default_dev_pusher()] {
            assert!(p.contains(STAGES_RULE), "{p}");
        }
        assert!(secretary_system_prompt().contains("stages=[]") && default_planner().contains("question に"));
        // どの役にも、同じ「仕事の目的」を渡す
        let pr = crate::gate::OpenPr { url: "u".into(), title: "t".into(), number: 1, repo: "o/api".into(), name: "api".into(), head_sha: "a".into() };
        for p in [
            secretary_system_prompt(),
            default_collector(),
            default_planner(),
            default_pusher(),
            default_dev_pusher(),
            worker_system_prompt(&t, AUTONOMY, "書店の運営"),
            desktop_brief(&t, None, None, &rules, AUTONOMY, "書店の運営"),
            pr_gate_detail(&pr, None, "書店の運営", &[], None),
        ] {
            assert!(p.contains(OUTCOME_RULE), "{p}");
        }
        assert!(worker_system_prompt(&t, AUTONOMY, "書店の運営").contains("書店の運営") && desktop_brief(&t, None, None, &rules, AUTONOMY, "書店の運営").contains("書店の運営"));
    }

    #[test]
    fn a_reviewer_stage_in_the_middle_tells_the_worker_to_stop_there_and_resume_after() {
        use crate::models::Verifier;
        let mut rules = crate::phases::default_rules();
        rules.swap(4, 5); // … → 実装 → レビュー → QA
        assert_eq!(rules[4].verifier, Verifier::Reviewer);
        let guide = phase_guide(DevPhase::Implementation, &rules, None);
        assert!(guide.contains("「レビュー」（別の確認役が PR を確かめる段階）の手前まで進めてください"), "{guide}");
        assert!(guide.contains("phase=review、pr_url（PR の URL）") && guide.contains("レビュー待ち") && guide.contains("## QA（phase=qa）"), "{guide}");
        assert!(!guide.contains("review:outcome"), "確認役の項目は、実行役が acceptance で出すものではない");
        assert!(guide.contains("PR 説明に「## 確認」の節を作り、マージする人が、読めばマージしてよいか決められるように") && guide.contains("  - アウトカムを満たす: "), "{guide}");
        // レビューが通って再開した後は、止まる話をしない
        let after = phase_guide(DevPhase::Qa, &rules, None);
        assert!(after.contains("止まらず、「QA」まで進めてください") && !after.contains("手前まで進めて") && !after.contains("## 確認"), "{after}");
    }

    #[test]
    fn the_phase_guide_follows_the_configured_stages() {
        use crate::models::{ChecklistItem, Verifier};
        let stage = |id: &str, label: &str, item: &str| PhaseRule {
            pstack_playbook: None,
            phase: DevPhase::parse(id).unwrap(),
            label: label.into(),
            verifier: Verifier::Worker,
            workflow: format!("{label}の進め方"),
            cautions: String::new(),
            acceptance: vec![ChecklistItem { id: item.into(), title: format!("{item} の項目"), how: "確かめる".into(), repos: vec![], enabled: true }],
        };
        let rules = vec![stage("plan", "計画", "goal"), stage("build", "作る", "tests")];
        let guide = phase_guide(rules[1].phase, &rules, None);
        assert!(guide.contains("計画 → 作る の順に進めます。今の段階は「作る」です") && guide.contains("止まらず、「作る」まで進めてください"), "{guide}");
        assert!(guide.contains("## 作る（phase=build）") && guide.contains("build:tests tests の項目") && !guide.contains("plan:goal"), "今の段階から後だけ");
        assert!(!guide.contains("別の確認役"), "確認役の段階が無ければ触れない");
    }

    #[test]
    fn pr_review_tasks_get_no_phase_rules_and_backfill_leaves_running_tasks_alone() {
        let rules = crate::phases::default_rules();
        for source in [crate::gate::SOURCE_GATE, crate::gate::SOURCE_FIX] {
            let mut t = task();
            t.source = source.into();
            t.phase = Some(DevPhase::Qa);
            let p = worker_initial_prompt(&t, None, &rules);
            assert!(!p.contains("# この仕事が踏む段階"), "{source} に段階の進め方を渡さない");
            t.phase = None;
            assert!(!worker_initial_prompt(&t, None, &rules).contains("# この仕事が踏む段階"));
        }
        let mut t = task();
        t.phase = Some(DevPhase::Design);
        let guide = worker_initial_prompt(&t, None, &rules);
        assert!(guide.contains("phase と acceptance を付けずに state=needs_you"));
        assert!(!guide.contains("phase=\"\""), "踏む段階は実行役には外せない: {guide}");
        assert!(acceptance_nudge(7, true).contains("mcp__belph-desktop__report を task_id=7"));
        // Desktop で report に届かない時は「完了」と言わずに止まる（判定役が完了にしないので、促し続けて終わらなくなる）
        assert!(desktop_brief(&t, None, None, &rules, AUTONOMY, "").contains("「完了: 」ではなく「確認: Belph の report に接続できず"));
    }

    #[test]
    fn worker_prompts_carry_task_and_instructions() {
        let t = task();
        let sys = worker_system_prompt(&t, AUTONOMY, "");
        assert!(sys.contains("#42") && sys.contains(&t.title));

        let p = worker_initial_prompt(&t, Some("テストも直して"), &[]);
        for part in ["#42", "レビュー指摘の修正", "PR の指摘3件を直す", "https://github.com/o/r/pull/7", "/Users/me/repo", "2026-10-15", "高", "テストも直して"] {
            assert!(p.contains(part), "{part} が無い");
        }
        assert!(!worker_initial_prompt(&t, None, &[]).contains("今回の指示"));
        assert!(!worker_initial_prompt(&t, Some("  "), &[]).contains("今回の指示"));

        assert!(worker_reply_prompt("B でお願いします").contains("B でお願いします"));
    }

    #[test]
    fn poteto_mode_is_invoked_first_and_belph_rules_take_precedence() {
        let p = with_poteto_mode("チケット #42 を進めてください。");
        assert!(p.starts_with("/pstack:poteto-mode\n"), "-p がスキルとして読み込むのは先頭のスラッシュコマンド: {p}");
        assert!(p.contains("チケット #42 を進めてください。") && p.contains(POTETO_PRECEDENCE));

        let skill = std::path::Path::new("/p/pstack/skills/poteto-mode/SKILL.md");
        let with = desktop_brief(&task(), None, Some(skill), &[], AUTONOMY, "");
        assert!(with.contains("/p/pstack/skills/poteto-mode/SKILL.md を Read") && with.contains(POTETO_PRECEDENCE));
        let without = desktop_brief(&task(), None, None, &[], AUTONOMY, "");
        assert!(!without.contains("poteto") && without.contains("# 進め方\n- 依頼の背景"));
    }

    #[test]
    fn desktop_conversations_report_to_their_own_task_through_the_user_scope_server() {
        let tool = format!("mcp__{}__report", crate::mcp::DESKTOP_SERVER_NAME);
        let brief = desktop_brief(&task(), None, None, &[], AUTONOMY, "");
        assert!(brief.contains(&format!("{tool} を task_id=42 で")), "{brief}");
        assert!(!brief.contains("この会話では使えない"));
        assert!(desktop_reply_brief(42, "B案で").contains(&format!("{tool} を task_id=42")));
        assert!(desktop_nudge_brief(42, "CI を待つ", AUTONOMY).contains(&format!("{tool}（task_id=42）")));
    }

    fn vars<'a>(items: &'a [String], notes: &'a [String], s: &'a Settings, open: &'a [Task], now: &'a str) -> AgentVars<'a> {
        AgentVars { items, notes, now, last_run: Some("2026-12-16T09:00:00+09:00"), settings: s, open_tasks: open }
    }

    #[test]
    fn the_collector_prompt_embeds_now_weekday_profile_reason_and_open_tasks() {
        let mut other = task();
        other.id = 3;
        other.source_url = None;
        let mut blocked = task();
        blocked.id = 4;
        blocked.status = TaskStatus::Blocked;
        blocked.blocker = Some("app#12 のマージ待ち".into());
        let s = settings("## タスクの出どころ\nGitHub");
        let items = vec!["- PR o/r#7「直す」 の CI: SUCCESS → FAILURE".to_string()];
        let notes = vec!["GitHub で変化があった".to_string()];
        let open = [task(), other, blocked];
        let p = agent_prompt(DEFAULT_COLLECTOR_PROMPT, &vars(&items, &notes, &s, &open, "2026-10-12T09:00:00+09:00"));
        for want in [
            "2026-10-12T09:00:00+09:00（月曜日）",
            "## タスクの出どころ\nGitHub",
            "\"sourceUrl\":\"https://github.com/o/r/pull/7\"",
            "\"id\":3",
            "- PR o/r#7「直す」 の CI: SUCCESS → FAILURE",
            "GitHub の変化が並んでいたら、それだけを見てください",
            "前回あなたが動いた時刻: 2026-12-16T09:00:00+09:00",
            "\"blocker\":\"app#12 のマージ待ち\"",
        ] {
            assert!(p.contains(want), "{want} が無い: {p}");
        }
        assert_eq!(p.matches("\"blocker\"").count(), 1, "blocked 以外には付けない");
        assert!(!p.contains("{{"), "差し込み残し: {p}");
    }

    #[test]
    fn the_collector_without_profile_is_told_not_to_collect_and_unparsable_now_is_kept() {
        let s = settings("  \n");
        let p = agent_prompt(DEFAULT_COLLECTOR_PROMPT, &vars(&[], &[], &s, &[], "not-a-date"));
        assert!(p.contains("インタビュー前なので収集しない"));
        assert!(p.contains("not-a-date") && p.contains("date で確認"));
        assert!(p.contains("（なし）"));
    }

    #[test]
    fn the_collector_role_keeps_its_rules() {
        let sys = agent_system_prompt(&default_collector());
        assert!(sys.contains("待っていることがまだ続いているかを gh などで調べます") && sys.contains("status=todo"));
        assert!(sys.contains("PR のレビューや approve を頼まれていても、チケットにしないでください"));
        assert!(sys.ends_with(NO_SECRETS), "個人情報・認証情報の注意は常に付く");
        let edited = agent_system_prompt("自作の役割");
        assert!(edited.starts_with("自作の役割") && edited.contains(NO_SECRETS), "役割を書き換えても注意は外れない");
    }

    #[test]
    fn edited_autonomy_reaches_the_workers() {
        let p = AutoPrompts { autonomy: "- 自作の自走方針".into() }.effective();
        let t = task();
        for text in [worker_system_prompt(&t, &p.autonomy, ""), desktop_brief(&t, None, None, &[], &p.autonomy, ""), desktop_nudge_brief(1, "続き", &p.autonomy)] {
            assert!(text.contains("- 自作の自走方針") && !text.contains(AUTONOMY), "{text}");
        }
    }

    #[test]
    fn autonomy_left_blank_or_equal_to_the_default_follows_the_default() {
        let d = default_auto_prompts();
        assert_eq!(AutoPrompts::default().effective(), d, "空は既定");
        assert_eq!(d.clone().normalized(), AutoPrompts::default(), "既定と同じなら保存しない");
        assert_eq!(AutoPrompts { autonomy: "- 自作".into() }.normalized().autonomy, "- 自作");
    }

    #[test]
    fn the_pusher_judges_each_stopped_task_and_leaves_the_work_to_workers() {
        let sys = agent_system_prompt(&default_pusher());
        assert_tools_in_scope(&sys, PUSHER_TOOLS);
        assert!(sys.contains("コードの変更や push、PR の作成は実行役がします"));
        assert!(sys.contains("Belph が自動で付けた文で、利用者が判断したことではありません"));
        assert!(sys.contains("approve、マージ、本番への反映、Issue や PR を閉じる・消すこと、外部への新しい投稿は、AI に頼まないでください"));
        let s = settings("x");
        let items = vec!["{\"id\":42,\"why\":\"止まったばかり\"}".to_string()];
        let p = agent_prompt(DEFAULT_PUSHER_PROMPT, &vars(&items, &[], &s, &[], "2026-12-18T10:00:00+09:00"));
        assert!(p.contains("{\"id\":42,\"why\":\"止まったばかり\"}") && p.contains("2 回に達したチケット"), "{p}");
        assert!(push_instructions(" 直す ").ends_with("利用者の返事ではありません。利用者にしか決められないことが出てきたら、止まって聞いてください）\n直す"));
    }
}
