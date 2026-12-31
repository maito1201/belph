//! 段階（工程）の決まり。どんな段階をどの順に踏むかは、仕事ごとに決めてチケットが持つ（Task.plan）。
//! 固定の並びに仕事を当てはめない: 誤字の修正と大きな機能では、踏む段階が違う。
//! - 設定（settings.phase_rules）は段階の型の置き場。plan を決める時に、型を写すか、その仕事だけの段階を書く（resolve_plan）
//! - plan を決めるのは、チケットを作る秘書・収集役、計画役、推進役、人。実行役は決められない（自分の受け入れ要件を自分で書き換えさせない）
//! - verifier=worker の段階: 作業した実行役が受け入れ要件を項目ごとに確かめて根拠を出し、全て ok の時だけ Belph が次の段階へ進める。
//!   段階の区切りで人の承認は取らない
//! - verifier=reviewer の段階: 作った会話とは別の、新しい会話の確認役が PR を項目ごとに確かめる（gate.rs。PR レビュー）。
//!   並びの途中にあれば、レビューが通るまでその先へ進めない
//!
//! 項目ごとの結果はチケットごとに残し（store の task_checks）、画面で段階ごとに ✓ ✗ を出す。受け取らなかった提出の結果も残す

use crate::checklist::{self, Submitted};
use crate::models::{CheckResult, CheckStatus, ChecklistItem, DevPhase, PhaseRule, Settings, Task, TaskPatch, Verifier};
use crate::state::Core;
use anyhow::{bail, Result};

fn item(id: &str, title: &str, how: &str) -> ChecklistItem {
    ChecklistItem { id: id.into(), title: title.into(), how: how.into(), repos: vec![], enabled: true }
}

fn rule(phase: DevPhase, workflow: &str, cautions: &str, acceptance: Vec<ChecklistItem>) -> PhaseRule {
    let label = builtin_label(phase.as_str()).unwrap_or(phase.as_str()).to_string();
    PhaseRule { pstack_playbook:None, phase, label, verifier: Verifier::Worker, workflow: workflow.into(), cautions: cautions.into(), acceptance }
}

/// 初期の段階の名前。名前を持たない古い保存を読む時にも使う
fn builtin_label(id: &str) -> Option<&'static str> {
    Some(match id {
        "requirements" => "要求整理",
        "spec" => "詳細要件",
        "design" => "UI/UX",
        "implementation" => "実装",
        "qa" => "QA",
        "review" => "レビュー",
        _ => return None,
    })
}

/// 初期の、確認役が PR を確かめる段階。items は確かめる項目
fn review_rule(items: Vec<ChecklistItem>) -> PhaseRule {
    PhaseRule {
        verifier: Verifier::Reviewer,
        ..rule(
            DevPhase::Review,
            "作った会話とは別の確認役（新しい会話）が、PR の今の head を受け入れ要件の項目ごとに確かめて結果を出す。マージしてよいかは Belph が項目の結果から決める。",
            "確認役は作った役・直した役の会話を引き継がない。直す項目があれば修正のチケットが直し、新しい会話で確かめ直す。",
            items,
        )
    }
}

/// 初期の段階の型。画面で編集できる（足す・消す・書き換える）
pub fn default_rules() -> Vec<PhaseRule> {
    vec![
        rule(
            DevPhase::Requirements,
            "出どころ（Issue・Notion・Slack）とコードを読み、誰の何がどう変われば良いか（アウトカム）と、範囲・範囲外を書く。",
            "依頼文・Issue の前提は古いことがある。リポジトリの現状と照らし、食い違いは書き出す。正本（URL・ブランチ・ファイル）は1つに決める。",
            vec![
                item("outcome", "アウトカムが一文で書かれている", "誰の何がどう変わる事で価値が発揮されるか、成功、失敗の基準が、作業としての正しさではなく、ビジネス構造など高い視座で定義されている。"),
                item("scope", "範囲と範囲外が決まっている", "触るリポジトリ・画面・API と、触らないものを列挙する。"),
                item("source", "正本が特定されている", "判断の元にした Issue・Notion・Figma・コードの場所を書く。"),
            ],
        ),
        rule(
            DevPhase::Spec,
            "ビジネスロジック・データ構造・境界条件などの詳細要件、テストで検査するべき項目を決め、それ以上の調査が不要になるまで文書として整理する。",
            "旧クライアント・既存データ・権限の無い利用者でも壊れないかを考える。",
            vec![
                item("behavior", "振る舞いと境界条件が列挙されている", "正常・NULL・空・権限なし・境界値・既存データの経路ごとに、どうなるべきかを書く。"),
                item("done_criteria", "完了条件がテストで確かめられる", "完了条件ごとに、どのテスト・どの操作で確かめるかを書く。\n要件通りにテストを書くと追加した実装が漏れなく検査される。"),
                item("compat", "互換性とリリース順序を説明できる", "旧クライアント・既存データへの影響、リリース順序、切り戻し方法を書く。この変更による障害リスク、互換性への影響が無い根拠を書く。"),
            ],
        ),
        rule(
            DevPhase::Design,
            "画面と操作の流れを決める。Figma などのデザインがあればそれを正本にする。画面の変わらない変更はこの工程を飛ばしてよい。",
            "頼まれていない画面の変更（項目の追加・削除・配置換え）をしない。既存の画面を1:1で保ち、加えるだけにする。",
            vec![
                item(
                    "screens",
                    "画面と操作の流れが決まっている",
                    "変える画面ごとに、表示・操作・空や失敗の時の見え方を書く。画面の変更が無いなら、その根拠（変えるのが API だけ など）を書く。",
                ),
                item(
                    "materials",
                    "UI/UXを合意形成するための資料が存在する",
                    "アプリケーションの完璧なモックアップが入ったデザイン資料が存在し、品質改善を終えて共有されている。\n\
                     利用者の CLAUDE.md と、そこで案内されている文書・スキルに、デザインシステムや資料の作り方・共有の手順があれば、それに従って作る。",
                ),
            ],
        ),
        rule(
            DevPhase::Implementation,
            "詳細要件に沿ってコードとテストを書き、lint とテストを通し、PR を出す（draft ではなく ready）。PR 説明に上流の工程で決めたことの要約を載せる。",
            "範囲外の変更をしない。認証・個人情報・外部入力を扱うコードは、セキュアコーディングのスキルや指針があれば読んでから書く。エラーを握りつぶさない。",
            vec![
                item("tests", "追加・変更したコードがテストで押さえられている", "テストと lint を実行し、コマンドと結果を書く。テストが完了条件を確かめていることを示す。"),
                item("pr", "PR が出ていて説明に上流の決定がある", "PR の URL と、説明に書いたアウトカム・範囲・完了条件の要約を示す。"),
            ],
        ),
        rule(
            DevPhase::Qa,
            "実装の変更内容から検査すべき項目を洗い出し、実際にアプリケーションを動かして品質検査を行う。",
            "共有されている開発環境を破壊しない。",
            vec![
                item("exercised", "実装が漏れなく検査されている", "変更を加えたコードを実際に動かしている。その際のエビデンスが残されている。"),
                item(
                    "verified",
                    "動作を高い視座で保証している",
                    "最低限動く、というだけでなく、アウトカムを実現できるかを確認する。\nパフォーマンス影響、デザインの崩れなど気がついた改善点が報告されている。",
                ),
                item(
                    "report",
                    "QAレポートが提出されている",
                    "クライアントからバックエンドまで e2e 検証で担保できる変更の場合、その検証のレポートが出来上がっている。\n\
                     利用者の CLAUDE.md と、そこで案内されている文書・スキルに QA の道具や手順があれば、それを使う。\n\
                     セキュリティ修正や軽微な修正の場合は不要（その根拠を書いて ok）。",
                ),
            ],
        ),
        review_rule(checklist::default_items()),
    ]
}

/// 保存してある設定を、今の形にそろえる（Store::get_settings が読むたびに通すので、読む側はそろった設定だけを見る）。
/// - 名前の無い段階には初期の名前（知らない id なら id）を付ける
/// - レビューの型（PR_REVIEW）は必ず置き、確認役が確かめる型にする。無ければ初期の型を足す
/// - 段階を設定できるようにする前の保存の PR レビューのチェックリスト（今は書き出さない prChecklist）は、レビューの型の受け入れ要件に移す
pub fn normalize(s: &mut Settings) {
    let old_checklist = s.pr_checklist.take();
    for r in &mut s.phase_rules {
        if r.label.trim().is_empty() {
            r.label = builtin_label(r.phase.as_str()).unwrap_or(r.phase.as_str()).to_string();
        }
    }
    match s.phase_rules.iter_mut().find(|r| r.phase == PR_REVIEW) {
        Some(r) => {
            r.verifier = Verifier::Reviewer;
            // phaseRules の無い保存は初期の段階で読まれる。利用者が編集したチェックリストを初期の項目で上書きしない
            if let Some(items) = old_checklist {
                r.acceptance = items;
            }
        }
        None => s.phase_rules.push(review_rule(old_checklist.unwrap_or_else(checklist::default_items))),
    }
}

/// 段階の id・名前・受け入れ要件の項目を確かめて、前後の空白を落とす（型にも、チケットの並びにも共通）
fn validate_stages(rules: Vec<PhaseRule>) -> Result<Vec<PhaseRule>> {
    let mut out: Vec<PhaseRule> = Vec::with_capacity(rules.len());
    for r in rules {
        let label = r.label.trim().to_string();
        if label.is_empty() {
            bail!("段階 {} に名前がありません", r.phase.as_str());
        }
        if out.iter().any(|o| o.phase == r.phase) {
            bail!("段階の ID {} が重複しています", r.phase.as_str());
        }
        let acceptance = checklist::validate_items(r.acceptance, &format!("{label}の受け入れ要件"))?;
        let pstack_playbook = r.pstack_playbook.filter(|_| r.verifier == Verifier::Worker);
        if let Some(name) = &pstack_playbook && !crate::prompts::known_playbook(name) {
            bail!("{label} の pstack 手順名が不明です。作業別手順を選び直してください");
        }
        out.push(PhaseRule { pstack_playbook, phase: r.phase, label, verifier: r.verifier, workflow: r.workflow.trim().into(), cautions: r.cautions.trim().into(), acceptance });
    }
    Ok(out)
}

/// 画面から保存された段階の型を確かめる。型は部品なので、いくつあっても、どの順でもよい。
/// ただしレビューの型（PR_REVIEW）は消せず、確認役が確かめる型のまま。仕事に結べない PR は、この型の受け入れ要件でレビューする
pub fn validate_types(rules: Vec<PhaseRule>) -> Result<Vec<PhaseRule>> {
    let rules = validate_stages(rules)?;
    match rules.iter().find(|r| r.phase == PR_REVIEW) {
        None => bail!("レビューの型は消せません（仕事に結べない PR は、この型でレビューします）"),
        Some(r) if r.verifier != Verifier::Reviewer => bail!("レビューの型の、受け入れ要件を確かめる役は変えられません"),
        Some(_) => Ok(rules),
    }
}

/// アシスタントが段階の型を1つだけ直す時の入力。書かなかった欄と項目は触らない
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct TypeEdit {
    /// 直す型の id。省くと新しい型を足す（label が要る）
    pub phase: Option<String>,
    pub label: Option<String>,
    pub workflow: Option<String>,
    pub cautions: Option<String>,
    #[serde(default)]
    pub add_acceptance: Vec<CustomItem>,
    #[serde(default)]
    pub update_acceptance: Vec<ItemEdit>,
    #[serde(default)]
    pub remove_acceptance: Vec<String>,
    /// 型そのものを消す
    #[serde(default)]
    pub remove: bool,
}

/// 受け入れ要件の1項目の書き換え。書かなかった欄は触らない
#[derive(Debug, Clone, serde::Deserialize)]
pub struct ItemEdit {
    pub id: String,
    pub title: Option<String>,
    pub how: Option<String>,
    pub enabled: Option<bool>,
}

/// 段階の型（types）のうち1つだけを直した全体と、直した型の id（消した時は None）を返す。ほかの型は触らない。
/// 新しい型と項目の id は Belph が振る（AI が書いた文字列を id にしない: 段階の id は確保したら解放しないので、際限なく増やさない）。
/// 型の id は stage_1, stage_2…、項目の id はその型の中で item_1, item_2…（画面で足した時と同じ形）
pub fn edit_type(types: &[PhaseRule], edit: TypeEdit) -> Result<(Vec<PhaseRule>, Option<DevPhase>)> {
    let mut rules = types.to_vec();
    let at = match edit.phase.as_deref().map(str::trim) {
        Some(id) => match rules.iter().position(|r| r.phase.as_str() == id) {
            Some(at) => at,
            None => bail!("段階の型 {id} はありません（型: {}）。新しい型を足す時は phase を省いて label を書いてください", rules.iter().map(|r| r.phase.as_str()).collect::<Vec<_>>().join(" / ")),
        },
        None => {
            if edit.remove {
                bail!("消す型の id を phase に書いてください");
            }
            if edit.label.as_deref().is_none_or(|l| l.trim().is_empty()) {
                bail!("新しい型には label（名前）が要ります。今ある型を直す時は phase に型の id を書いてください");
            }
            let phase = (1..)
                .map(|n| format!("stage_{n}"))
                .find(|id| rules.iter().all(|r| r.phase.as_str() != id))
                .and_then(|id| DevPhase::parse(&id))
                .expect("stage_<n> は段階の id に使える");
            rules.push(PhaseRule { pstack_playbook:None, phase, label: String::new(), verifier: Verifier::Worker, workflow: String::new(), cautions: String::new(), acceptance: vec![] });
            rules.len() - 1
        }
    };
    if edit.remove {
        rules.remove(at);
        return Ok((validate_types(rules)?, None));
    }
    let rule = &mut rules[at];
    if let Some(v) = edit.label {
        rule.label = v;
    }
    if let Some(v) = edit.workflow {
        rule.workflow = v;
    }
    if let Some(v) = edit.cautions {
        rule.cautions = v;
    }
    let known = |items: &[ChecklistItem]| items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>().join(" / ");
    for u in edit.update_acceptance {
        let Some(item) = rule.acceptance.iter_mut().find(|i| i.id == u.id.trim()) else {
            bail!("{}の受け入れ要件に {} はありません（項目: {}）", rule.label, u.id, known(&rule.acceptance));
        };
        if let Some(v) = u.title {
            item.title = v;
        }
        if let Some(v) = u.how {
            item.how = v;
        }
        if let Some(v) = u.enabled {
            item.enabled = v;
        }
    }
    // 同じ呼び出しで消した項目の id は、足す項目に使い回さない（結果は項目の id に付いて残るので、消した項目の結果が新しい項目のものに見えないように）
    let mut used: Vec<String> = rule.acceptance.iter().map(|i| i.id.clone()).collect();
    for id in edit.remove_acceptance {
        let Some(i) = rule.acceptance.iter().position(|i| i.id == id.trim()) else {
            bail!("{}の受け入れ要件に {id} はありません（項目: {}）", rule.label, known(&rule.acceptance));
        };
        rule.acceptance.remove(i);
    }
    for a in edit.add_acceptance {
        let id = (1..).map(|n| format!("item_{n}")).find(|id| !used.contains(id)).expect("空いている番号は必ずある");
        used.push(id.clone());
        rule.acceptance.push(ChecklistItem { id, title: a.title, how: a.how, repos: vec![], enabled: true });
    }
    let phase = rule.phase;
    Ok((validate_types(rules)?, Some(phase)))
}

/// チケットの段階の並びを確かめる。空は「段階を踏まない仕事」。
/// 別の確認役が確かめる段階は1つまでで（位置は自由）、有効な項目が1つ以上要る。これは PR レビューの仕組み（gate.rs: PR ごとに
/// レビューのチケット1件・マージ可否を項目から決める）をそのまま使うために Belph が置いた制約
pub fn validate_plan(plan: Vec<PhaseRule>) -> Result<Vec<PhaseRule>> {
    let plan = validate_stages(plan)?;
    let mut reviewers = plan.iter().filter(|r| r.verifier == Verifier::Reviewer);
    if let Some(first) = reviewers.next() {
        if let Some(second) = reviewers.next() {
            bail!("別の確認役が確かめる段階は、1つの仕事に1つまでです（「{}」が2つ目）", second.label);
        }
        if !first.acceptance.iter().any(|a| a.enabled) {
            bail!("別の確認役が確かめる段階「{}」には、有効な受け入れ要件が1つ以上必要です", first.label);
        }
    }
    Ok(plan)
}

/// 秘書・収集役・計画役・推進役が書く、段階の並びの1要素
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(untagged)]
pub enum StageSpec {
    /// 段階の id: そのチケットが今持っている段階（そのまま残す）か、設定の型（写す）
    Id(String),
    /// その仕事だけの段階。id は Belph が振る
    Custom(CustomStage),
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct CustomStage {
    pub label: String,
    #[serde(default)]
    pub workflow: String,
    #[serde(default)]
    pub cautions: String,
    #[serde(default)]
    pub verifier: Verifier,
    #[serde(default)]
    pub acceptance: Vec<CustomItem>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct CustomItem {
    pub title: String,
    #[serde(default)]
    pub how: String,
}

/// 書かれた並びを、チケットが持つ段階の並びにする。id は今の並び（current）→ 設定の型（types）の順に探して写す。
/// その仕事だけの段階には s1, s2… の id を振る（AI が書いた文字列を id にしない: 段階の id は確保したら解放しないので、際限なく増やさない）。
/// 今の並びで使っている id は振らない（残っている結果が、別の段階の結果に見えないように）
pub fn resolve_plan(types: &[PhaseRule], current: &[PhaseRule], specs: Vec<StageSpec>) -> Result<Vec<PhaseRule>> {
    let named: Vec<&str> = specs.iter().filter_map(|s| if let StageSpec::Id(id) = s { Some(id.trim()) } else { None }).collect();
    let taken = |id: &str| named.contains(&id) || current.iter().chain(types).any(|r| r.phase.as_str() == id);
    let mut next = 0;
    let mut plan = Vec::with_capacity(specs.len());
    for spec in &specs {
        plan.push(match spec {
            StageSpec::Id(id) => {
                let id = id.trim();
                let Some(found) = current.iter().chain(types).find(|r| r.phase.as_str() == id) else {
                    let known: Vec<&str> = types.iter().map(|r| r.phase.as_str()).collect();
                    bail!("stages の {id} は段階の型にありません（型: {}）。型に無い段階は、id ではなく {{label, workflow, acceptance:[{{title, how}}]}} で書いてください", known.join(" / "));
                };
                found.clone()
            }
            StageSpec::Custom(c) => {
                let phase = loop {
                    next += 1;
                    let id = format!("s{next}");
                    if !taken(&id) {
                        break DevPhase::parse(&id).expect("s<n> は段階の id に使える");
                    }
                };
                let acceptance = c
                    .acceptance
                    .iter()
                    .enumerate()
                    .map(|(i, a)| ChecklistItem { id: format!("a{}", i + 1), title: a.title.clone(), how: a.how.clone(), repos: vec![], enabled: true })
                    .collect();
                PhaseRule { pstack_playbook:None, phase, label: c.label.clone(), verifier: c.verifier, workflow: c.workflow.clone(), cautions: c.cautions.clone(), acceptance }
            }
        });
    }
    validate_plan(plan)
}

/// チケットの段階の並びを決める・決め直す（who は履歴に残す、決めた役）。
/// - 今の段階は、指定（phase）があればそれ、無ければ今の段階が新しい並びにあればそのまま、無ければ最初の段階。空の並びなら段階なし
/// - id が残る段階の結果は残し、無くなった段階の結果は消す
pub fn set_plan(core: &Core, task_id: i64, plan: Vec<PhaseRule>, phase: Option<DevPhase>, who: &str) -> Result<Task> {
    let before = core.store.get_task(task_id)?.ok_or_else(|| anyhow::anyhow!("タスク #{task_id} が見つかりません"))?;
    apply_plan(core, &before, plan, phase, who, TaskPatch::default())
}

/// 新着の再通知で実行役がすぐ起動しても、段階とアウトカムが一緒に届くようにする。
pub(crate) fn plan_new_task(core: &Core, before: &Task, plan: Vec<PhaseRule>, phase: Option<DevPhase>, detail: String) -> Result<Task> {
    apply_plan(core, before, plan, phase, "計画役", TaskPatch {
        planning_from: Some(before.updated_at.clone()), detail: Some(detail), ..Default::default()
    })
}

fn apply_plan(core: &Core, before: &Task, plan: Vec<PhaseRule>, phase: Option<DevPhase>, who: &str, mut patch: TaskPatch) -> Result<Task> {
    let task_id = before.id;
    let plan = validate_plan(plan)?;
    if let Some(p) = phase.filter(|p| index_of(&plan, *p).is_none()) {
        bail!("今の段階に指定した {} は、決めた段階の並びにありません（{}）", p.as_str(), plan.iter().map(|r| r.phase.as_str()).collect::<Vec<_>>().join(" / "));
    }
    let now = phase.or(before.phase.filter(|p| index_of(&plan, *p).is_some())).or(plan.first().map(|r| r.phase));
    if patch.planning_from.is_none() {
        core.store.keep_task_checks(task_id, &plan.iter().map(|r| r.phase).collect::<Vec<_>>())?;
    }
    let text = if plan.is_empty() {
        format!("{who}が段階を決めた: 段階を踏まない仕事")
    } else {
        let flow: Vec<&str> = plan.iter().map(|r| r.label.as_str()).collect();
        format!("{who}が段階を決めた: {}（今は{}）", flow.join(" → "), now.map_or_else(String::new, |p| label_of(&plan, p)))
    };
    patch.plan = Some(plan);
    patch.phase = Some(now);
    // 段階が決まらずに人に回っていたチケットは、決まったので新着に戻す（自動で着手へ流れる）
    if before.status == crate::models::TaskStatus::NeedsYou && before.needs.as_deref().is_some_and(|n| n.starts_with(crate::prompts::PLAN_NEEDS_PREFIX)) {
        patch.status = Some(crate::models::TaskStatus::Todo);
        patch.needs = Some(String::new());
    }
    let task = core.store.update_task(task_id, patch)?;
    core.store.add_event(task_id, "phase", &text)?;
    core.emit_tasks();
    Ok(task)
}

/// 段階の名前。並びに無い段階は id をそのまま出す
pub fn label_of(rules: &[PhaseRule], phase: DevPhase) -> String {
    rule_of(rules, phase).map_or_else(|| phase.as_str().to_string(), |r| r.label.clone())
}

/// 並びの中での位置。並びに無い段階は None
pub fn index_of(rules: &[PhaseRule], phase: DevPhase) -> Option<usize> {
    rules.iter().position(|r| r.phase == phase)
}

/// 別の確認役が PR を確かめる段階（チケットの並びには1つまで）
pub fn review_stage(rules: &[PhaseRule]) -> Option<&PhaseRule> {
    rules.iter().find(|r| r.verifier == Verifier::Reviewer)
}

/// レビューの型の id。段階の型（設定）に必ずある（normalize が置き、validate_types が消させない）
pub const PR_REVIEW: DevPhase = DevPhase::Review;

/// 段階の型（設定）のうち、レビューの型。仕事に結べない PR と、段階を踏まない仕事の PR をこの型でレビューする
pub fn review_type(types: &[PhaseRule]) -> Option<&PhaseRule> {
    types.iter().find(|r| r.phase == PR_REVIEW && r.verifier == Verifier::Reviewer)
}

/// 実行役が自分で進める段階（上流から順）
pub fn worker_stages(rules: &[PhaseRule]) -> impl Iterator<Item = &PhaseRule> {
    rules.iter().filter(|r| r.verifier == Verifier::Worker)
}

/// 実行役が進める最後の段階
pub fn last_worker_stage(rules: &[PhaseRule]) -> Option<&PhaseRule> {
    worker_stages(rules).last()
}

/// to が from より下流か。from が無い・設定に無い時は付け直すだけなので、先へ進むとは見ない
pub fn is_forward(rules: &[PhaseRule], from: Option<DevPhase>, to: Option<DevPhase>) -> bool {
    let i = |p: Option<DevPhase>| p.and_then(|p| index_of(rules, p));
    matches!((i(from), i(to)), (Some(f), Some(t)) if t > f)
}

/// 実行役が自分で進める段階か。設定に無い段階（消された段階）と、確認役が確かめる段階は違う
pub fn is_worker_stage(rules: &[PhaseRule], phase: DevPhase) -> bool {
    rule_of(rules, phase).is_some_and(|r| r.verifier == Verifier::Worker)
}

/// 段階を before から after に戻した時（手戻り）に、結果を消す段階: 戻り先とそれより後。確かめ直すので前の結果は出さない。
/// 先へ進む時と、段階を付けるだけの時（before が無い・設定に無い）は消さない（同じ報告で出した結果を残す）
pub fn checks_to_clear(rules: &[PhaseRule], before: Option<DevPhase>, after: DevPhase) -> Vec<DevPhase> {
    match (before.and_then(|p| index_of(rules, p)), index_of(rules, after)) {
        (Some(from), Some(to)) if to < from => rules[to..].iter().map(|r| r.phase).collect(),
        _ => Vec::new(),
    }
}

/// 段階の決まり（作業フロー・受け入れ要件）に従わせるタスクか。踏む段階が決まっているチケットのうち、
/// 検品・修正（確認役が PR の項目で確かめる。段階は開発ビューに出すためだけに持つ）を除く
pub fn governed(task: &Task) -> bool {
    !task.stages().is_empty() && task.source != crate::gate::SOURCE_GATE && task.source != crate::gate::SOURCE_FIX
}

/// 作業ディレクトリ（解決済みの絶対パス）のリポジトリ（owner/name, name）を git の origin から取る。
/// 取れなければ None（受け入れ要件は対象を絞った項目も含めて求める）
pub fn repo_of(cwd: &std::path::Path) -> Option<(String, String)> {
    let mut git = std::process::Command::new("git");
    crate::env::Quiet::quiet(&mut git);
    let out = git.arg("-C").arg(cwd).args(["remote", "get-url", "origin"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let full = owner_name_of_remote(String::from_utf8_lossy(&out.stdout).trim())?;
    let name = full.rsplit('/').next().unwrap_or(&full).to_string();
    Some((full, name))
}

/// git の remote URL（https・ssh）から owner/name を取り出す
fn owner_name_of_remote(url: &str) -> Option<String> {
    let path = url.trim_end_matches('/').trim_end_matches(".git");
    let path = path.rsplit_once(':').map_or(path, |(head, tail)| if head.contains("://") { path } else { tail });
    let mut parts = path.rsplit('/');
    let name = parts.next().filter(|s| !s.is_empty())?;
    let owner = parts.next().filter(|s| !s.is_empty() && !s.contains(':'))?;
    Some(format!("{owner}/{name}"))
}

/// その工程の決まり
pub fn rule_of(rules: &[PhaseRule], phase: DevPhase) -> Option<&PhaseRule> {
    rules.iter().find(|r| r.phase == phase)
}

/// リポジトリ（owner/name, name）に当てはまる、有効な受け入れ要件。リポジトリが分からない時は、
/// 対象を絞った項目も落とさずに全て求める（黙って要件を減らさない）
pub fn acceptance_for<'a>(rules: &'a [PhaseRule], phase: DevPhase, repo: Option<(&str, &str)>) -> Vec<&'a ChecklistItem> {
    let Some(rule) = rule_of(rules, phase) else { return Vec::new() };
    match repo {
        Some((full, name)) => checklist::applicable(&rule.acceptance, full, name),
        None => rule.acceptance.iter().filter(|i| i.enabled).collect(),
    }
}

/// from の段階を終えて to へ進む（または done で終える＝to が None）時に通る段階（上流から順。確認役の段階も含む）。
/// done は、実行役が進める最後の段階まで（その後ろの確認役の段階は、終えた後に確認役が確かめる）。
/// 戻る時（手戻り）と、from・to が並びに無い時は無い
pub fn phases_to_pass(rules: &[PhaseRule], from: DevPhase, to: Option<DevPhase>) -> Vec<DevPhase> {
    let Some(start) = index_of(rules, from) else { return Vec::new() };
    let end = match to {
        Some(to) => index_of(rules, to).unwrap_or(start),
        None => rules.iter().rposition(|r| r.verifier == Verifier::Worker).map_or(start, |i| i + 1),
    };
    rules[start..end.max(start)].iter().map(|r| r.phase).collect()
}

/// 提出された受け入れ要件を、通る段階の項目と突き合わせた結果
pub struct Examined {
    /// 項目に当てはまり、書き方も足りている結果（ok・ng・human。項目の id は段階の中の id）。受け取らない提出でも画面に出すために残す
    pub results: Vec<(DevPhase, Vec<CheckResult>)>,
    /// 受け取れない理由。空なら全項目が ok
    pub problems: Vec<String>,
}

impl Examined {
    /// 全項目が ok の時だけ受け取る
    pub fn accepted(self) -> Result<Vec<(DevPhase, Vec<CheckResult>)>> {
        if !self.problems.is_empty() {
            bail!("工程を進められません:\n- {}", self.problems.join("\n- "));
        }
        Ok(self.results)
    }
}

/// 提出された受け入れ要件の結果を、通る段階の項目と突き合わせる。id は「段階:項目」（例 requirements:outcome）
pub fn examine(rules: &[PhaseRule], passing: &[DevPhase], repo: Option<(&str, &str)>, submitted: Vec<Submitted>) -> Examined {
    // 確認役の段階は、項目ではなく PR のレビューの結論で通す（mcp の report が確かめる）
    let mut by_phase: Vec<(DevPhase, Vec<Submitted>)> = passing.iter().filter(|p| is_worker_stage(rules, **p)).map(|p| (*p, Vec::new())).collect();
    let mut stray = Vec::new();
    for s in submitted {
        // 段階の id は文字列のまま比べる（書き間違いを段階の id として確保しない）
        let slot = s.id.split_once(':').and_then(|(p, _)| by_phase.iter_mut().find(|(q, _)| q.as_str() == p));
        match slot {
            Some((_, subs)) => subs.push(s),
            None => stray.push(s.id),
        }
    }
    let mut problems = Vec::new();
    if !stray.is_empty() {
        problems.push(format!("通る工程の受け入れ要件に無い項目: {}（id は「工程:項目」の形）", stray.join(", ")));
    }
    let mut out = Vec::new();
    for (phase, subs) in by_phase {
        // エラーにも「工程:項目」の id で出す（実行役がそのまま出し直せるように）
        let prefix = format!("{}:", phase.as_str());
        let items: Vec<ChecklistItem> =
            acceptance_for(rules, phase, repo).into_iter().map(|i| ChecklistItem { id: format!("{prefix}{}", i.id), ..i.clone() }).collect();
        let (mut results, wrong) = checklist::examine(&items.iter().collect::<Vec<_>>(), subs);
        if !wrong.is_empty() {
            problems.push(format!("{}の受け入れ要件: 受け取れません。直して出し直してください:\n- {}", label_of(rules, phase), wrong.join("\n- ")));
        }
        for r in results.iter().filter(|r| r.status != CheckStatus::Ok) {
            problems.push(match r.status {
                CheckStatus::Ng => format!("{}（{}）を満たしていない。直してから進める: {}", r.id, r.title, r.fix),
                _ => format!(
                    "{}（{}）は人の確認が要る。phase と acceptance を付けずに state=needs_you で、needs に確かめてほしいことを書いて人に回す（返事が来たら、その返事を根拠に ok で出し直す）: {}",
                    r.id, r.title, r.fix
                ),
            });
        }
        for r in &mut results {
            r.id = r.id[prefix.len()..].to_string();
        }
        out.push((phase, results));
    }
    Examined { results: out, problems }
}

/// 履歴に残す受け入れ要件の結果（項目ごとに1行）
pub fn results_text(rules: &[PhaseRule], results: &[(DevPhase, Vec<CheckResult>)]) -> String {
    let mut lines = Vec::new();
    for (phase, items) in results {
        let label = label_of(rules, *phase);
        for i in items {
            lines.push(format!("✓ {label} {}: {}（{}）", i.title, i.evidence, i.checked));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Settings;

    fn ok(id: &str) -> Submitted {
        Submitted { id: id.into(), status: CheckStatus::Ok, checked: "Issue #3 を読んだ".into(), evidence: "本文に記載".into(), fix: String::new() }
    }

    fn accept(rules: &[PhaseRule], passing: &[DevPhase], repo: Option<(&str, &str)>, submitted: Vec<Submitted>) -> Result<Vec<(DevPhase, Vec<CheckResult>)>> {
        examine(rules, passing, repo, submitted).accepted()
    }

    #[test]
    fn configured_playbooks_follow_the_ticket_copy_and_reject_paths() {
        let mut template = stage("study","調査",&[]);
        template.pstack_playbook = Some("playbook-investigation".into());
        let plan = resolve_plan(&[template.clone()],&[],vec![StageSpec::Id("study".into())]).unwrap();
        template.pstack_playbook = Some("playbook-../worker".into());
        assert!(validate_plan(vec![template]).is_err());
        assert_eq!(plan[0].pstack_playbook.as_deref(),Some("playbook-investigation"));
    }

    fn stage(id: &str, label: &str, items: &[&str]) -> PhaseRule {
        PhaseRule { label: label.into(), ..rule(DevPhase::parse(id).unwrap(), "", "", items.iter().map(|i| item(i, &format!("{i} の項目"), "確かめる")).collect()) }
    }

    fn ids(rules: &[PhaseRule]) -> Vec<&'static str> {
        rules.iter().map(|r| r.phase.as_str()).collect()
    }

    #[test]
    fn defaults_are_five_worker_stages_then_the_review_and_are_valid() {
        let rules = validate_types(default_rules()).unwrap();
        assert!(validate_plan(default_rules()).is_ok(), "初期の型をそのまま並べても、チケットの並びになる");
        assert_eq!(ids(&rules), ["requirements", "spec", "design", "implementation", "qa", "review"]);
        assert_eq!(rules.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["要求整理", "詳細要件", "UI/UX", "実装", "QA", "レビュー"]);
        assert!(rules.iter().all(|r| !r.workflow.is_empty() && !r.acceptance.is_empty()));
        assert!(rules[..5].iter().all(|r| r.verifier == Verifier::Worker));
        let review = review_stage(&rules).unwrap();
        assert_eq!((review.phase, review.acceptance.clone()), (DevPhase::Review, checklist::default_items()));
        assert_eq!(last_worker_stage(&rules).unwrap().phase, DevPhase::Qa);
    }

    #[test]
    fn stage_ids_are_interned_and_only_lowercase_ascii_ids_are_valid() {
        let a = DevPhase::parse("plan-1_x").unwrap();
        assert_eq!((a, a.as_str()), (DevPhase::parse("plan-1_x").unwrap(), "plan-1_x"));
        assert_eq!(DevPhase::parse("qa"), Some(DevPhase::Qa));
        for bad in ["", "Plan", "計画", "a b", "none", &"x".repeat(41)] {
            assert_eq!(DevPhase::parse(bad), None, "{bad}");
        }
        assert_eq!(serde_json::to_string(&a).unwrap(), "\"plan-1_x\"");
        assert_eq!(serde_json::from_str::<DevPhase>("\"plan-1_x\"").unwrap(), a);
        assert!(serde_json::from_str::<DevPhase>("\"Plan\"").unwrap_err().to_string().contains("段階の ID"));
    }

    #[test]
    fn stages_can_be_added_removed_and_reordered() {
        // 足す・並べ替える
        let mut rules = default_rules();
        rules.insert(0, stage("research", "調査", &["found"]));
        rules.swap(2, 3);
        assert_eq!(ids(&validate_types(rules).unwrap()), ["research", "requirements", "design", "spec", "implementation", "qa", "review"]);
        // 消す。受け入れ要件の無い段階もよい。レビューの型だけは消せず、確かめる役も変えられない
        let review = review_type(&default_rules()).unwrap().clone();
        let two = validate_types(vec![stage("plan", " 計画 ", &[]), review.clone()]).unwrap();
        assert_eq!((ids(&two), two[0].label.as_str()), (vec!["plan", "review"], "計画"));
        let err = |rules: Vec<PhaseRule>| validate_types(rules).unwrap_err().to_string();
        assert!(err(vec![stage("plan", "計画", &[])]).contains("レビューの型は消せません"));
        assert!(err(vec![]).contains("レビューの型は消せません"));
        assert!(err(vec![PhaseRule { verifier: Verifier::Worker, ..review }]).contains("確かめる役は変えられません"));
    }

    #[test]
    fn types_and_plans_refuse_duplicates_nameless_and_bad_items() {
        for check in [validate_types as fn(Vec<PhaseRule>) -> Result<Vec<PhaseRule>>, validate_plan] {
            let err = |rules: Vec<PhaseRule>| check(rules).unwrap_err().to_string();
            let mut dup = default_rules();
            dup.insert(1, dup[0].clone());
            assert!(err(dup).contains("requirements が重複"));
            assert!(err(vec![stage("plan", "  ", &[])]).contains("名前がありません"));
            let mut bad = default_rules();
            bad[1].acceptance[0].id = "振る舞い".into();
            assert!(err(bad).contains("詳細要件の受け入れ要件"));
        }
        assert!(validate_plan(vec![]).unwrap().is_empty(), "段階を踏まない並びでもよい");
    }

    #[test]
    fn types_are_parts_so_reviewers_are_free_but_a_plan_takes_one_reviewer_anywhere() {
        let reviewer = |id: &str| PhaseRule { verifier: Verifier::Reviewer, ..stage(id, id, &["a"]) };
        // 型: 確認役の型は、レビューの型のほかにいくつあっても、どこにあってもよい
        let review = review_type(&default_rules()).unwrap().clone();
        assert!(validate_types(vec![reviewer("r1"), stage("build", "作る", &[]), review, reviewer("r2")]).is_ok());
        // チケットの並び: 確認役の段階は1つまで。位置は自由（QA の前でも後でも）
        let err = |rules: Vec<PhaseRule>| validate_plan(rules).unwrap_err().to_string();
        assert!(err(vec![stage("build", "作る", &[]), reviewer("r1"), reviewer("r2")]).contains("1つまで"));
        assert!(validate_plan(vec![stage("build", "作る", &[]), reviewer("r1"), stage("qa", "QA", &[])]).is_ok());
        assert!(validate_plan(vec![reviewer("r1"), stage("build", "作る", &[])]).is_ok());
        assert!(validate_plan(vec![reviewer("r1")]).is_ok(), "確認役の段階だけでもよい");
        let mut off = reviewer("r1");
        off.acceptance[0].enabled = false;
        assert!(err(vec![off.clone()]).contains("有効な受け入れ要件"));
        assert!(validate_types(vec![off, review_type(&default_rules()).unwrap().clone()]).is_ok(), "型なら有効な項目が無くてもよい");
    }

    fn spec(v: serde_json::Value) -> Vec<StageSpec> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_plan_is_written_from_type_ids_and_stages_of_its_own_with_ids_given_by_belph() {
        let types = default_rules();
        // 誤字の修正: その仕事だけの段階 → 型のレビュー
        let plan = resolve_plan(
            &types,
            &[],
            spec(serde_json::json!([{ "label": "直す", "workflow": "誤字を直す", "acceptance": [{ "title": "直っている", "how": "差分を読む" }, { "title": "ほかに同じ誤字が無い" }] }, "review"])),
        )
        .unwrap();
        assert_eq!(ids(&plan), ["s1", "review"]);
        assert_eq!((plan[0].label.as_str(), plan[0].verifier, plan[0].workflow.as_str()), ("直す", Verifier::Worker, "誤字を直す"));
        assert_eq!(plan[0].acceptance.iter().map(|a| (a.id.as_str(), a.title.as_str(), a.enabled)).collect::<Vec<_>>(), [("a1", "直っている", true), ("a2", "ほかに同じ誤字が無い", true)]);
        assert_eq!(plan[1], types[5], "型はそのまま写す");
        // 段階を踏まない仕事
        assert!(resolve_plan(&types, &[], vec![]).unwrap().is_empty());
        // 型に無い id は断り、型の一覧と書き方を返す
        let err = resolve_plan(&types, &[], spec(serde_json::json!(["deploy"]))).unwrap_err().to_string();
        assert!(err.contains("deploy は段階の型にありません") && err.contains("requirements / spec") && err.contains("label"), "{err}");
        // 並びの決まり（確認役は1つまで）はここでも効く
        let two = spec(serde_json::json!(["review", { "label": "もう1回見る", "verifier": "reviewer", "acceptance": [{ "title": "x" }] }]));
        assert!(resolve_plan(&types, &[], two).unwrap_err().to_string().contains("1つまで"));
    }

    #[test]
    fn replanning_keeps_the_tasks_own_stages_and_never_reuses_an_id_in_use() {
        let mut types = default_rules();
        let current = resolve_plan(&types, &[], spec(serde_json::json!([{ "label": "調べる" }, "implementation"]))).unwrap();
        assert_eq!(ids(&current), ["s1", "implementation"]);
        // 型を後から変えても、チケットが持つ段階（id で書いた分）はチケットのものを残す
        types[3].label = "作り込む".into();
        types[3].acceptance.clear();
        let next = resolve_plan(&types, &current, spec(serde_json::json!(["s1", "implementation", { "label": "仕上げ" }, "qa"]))).unwrap();
        assert_eq!(ids(&next), ["s1", "implementation", "s2", "qa"], "新しい段階には、今の並びで使っていない id を振る");
        assert_eq!((next[0].label.as_str(), next[1].label.as_str(), next[1].acceptance.len()), ("調べる", "実装", current[1].acceptance.len()));
        // 今の並びの s1 を外して新しい段階を足しても、s1 は振り直さない（残っていた結果が別の段階の結果に見えないように）
        let fresh = resolve_plan(&types, &current, spec(serde_json::json!([{ "label": "別の調べ方" }, "implementation"]))).unwrap();
        assert_eq!(ids(&fresh), ["s2", "implementation"]);
    }

    #[test]
    fn settings_saved_before_stages_get_labels_and_the_review_stage_with_their_checklist() {
        let mine = vec![item("mine", "自分で足した項目", "確かめる")];
        let old_rules: Vec<PhaseRule> = default_rules().into_iter().take(5).map(|r| PhaseRule { label: String::new(), ..r }).collect();
        let mut s = Settings { pr_checklist: Some(mine.clone()), phase_rules: old_rules.clone(), ..Default::default() };
        normalize(&mut s);
        assert_eq!(ids(&s.phase_rules), ["requirements", "spec", "design", "implementation", "qa", "review"]);
        assert_eq!(s.phase_rules[2].label, "UI/UX");
        let review = review_stage(&s.phase_rules).unwrap();
        assert_eq!((review.label.as_str(), &review.acceptance), ("レビュー", &mine));
        assert_eq!(s.pr_checklist, None);
        assert!(validate_types(s.phase_rules.clone()).is_ok());

        // phaseRules の無い保存（初期の段階で読まれる）でも、編集したチェックリストを移す
        let mut s = Settings { pr_checklist: Some(mine.clone()), ..Default::default() };
        normalize(&mut s);
        assert_eq!((s.phase_rules.len(), &review_stage(&s.phase_rules).unwrap().acceptance), (6, &mine));

        // 名前の無い段階だけでも前の保存と見て、初期の項目で足す
        let mut s = Settings { phase_rules: old_rules, ..Default::default() };
        normalize(&mut s);
        assert_eq!(review_stage(&s.phase_rules).unwrap().acceptance, checklist::default_items());

        // レビューの型が無い保存には、初期のレビューの型を足す。確かめる役が変わっていたら確認役に戻す。知らない id の名前は id
        let mut s = Settings { phase_rules: vec![stage("plan", "", &[]), stage("build", "作る", &[])], ..Default::default() };
        normalize(&mut s);
        assert_eq!((ids(&s.phase_rules), s.phase_rules[0].label.as_str()), (vec!["plan", "build", "review"], "plan"));
        assert_eq!(review_type(&s.phase_rules).unwrap().acceptance, checklist::default_items());
        let mut worker = Settings { phase_rules: vec![stage("review", "見る", &["mine"])], ..Default::default() };
        normalize(&mut worker);
        let r = review_type(&worker.phase_rules).unwrap();
        assert_eq!((r.label.as_str(), r.acceptance.len()), ("見る", 1), "レビューの型の中身は保つ");
        assert!(validate_types(s.phase_rules).is_ok() && validate_types(worker.phase_rules).is_ok());
    }

    #[test]
    fn passing_phases_cover_skipped_ones_and_done_and_not_going_back() {
        let rules = default_rules();
        let (req, spec, design, imp, qa) = (DevPhase::Requirements, DevPhase::Spec, DevPhase::Design, DevPhase::Implementation, DevPhase::Qa);
        assert_eq!(phases_to_pass(&rules, req, Some(spec)), vec![req]);
        assert_eq!(phases_to_pass(&rules, spec, Some(imp)), vec![spec, design]);
        assert_eq!(phases_to_pass(&rules, imp, None), vec![imp, qa], "done は実行役が進める最後の段階まで（その後ろの確認役の段階は含めない）");
        // 確認役の段階が途中にある並びでは、その先へ進む時に確認役の段階も通る（PR のレビューで通す）
        let mid = vec![stage("build", "作る", &["tests"]), PhaseRule { verifier: Verifier::Reviewer, ..stage("rv", "レビュー", &["a"]) }, stage("check", "確かめる", &["works"])];
        let (b, r, c) = (mid[0].phase, mid[1].phase, mid[2].phase);
        assert_eq!(phases_to_pass(&mid, b, Some(r)), vec![b]);
        assert_eq!(phases_to_pass(&mid, b, Some(c)), vec![b, r]);
        assert_eq!(phases_to_pass(&mid, b, None), vec![b, r, c]);
        assert_eq!(phases_to_pass(&mid, r, None), vec![r, c]);
        // 項目で確かめるのは実行役の段階だけ
        let ex = examine(&mid, &[b, r, c], None, vec![ok("build:tests"), ok("check:works")]);
        assert!(ex.problems.is_empty() && ex.results.iter().map(|(p, _)| *p).collect::<Vec<_>>() == vec![b, c], "{:?}", ex.problems);
        assert!(phases_to_pass(&rules, qa, Some(spec)).is_empty());
        // 設定に無い段階からは、確かめる段階が無い（付け直させる）
        let gone = DevPhase::parse("gone").unwrap();
        assert!(phases_to_pass(&rules, gone, None).is_empty() && phases_to_pass(&rules, spec, Some(gone)).is_empty());
        assert!(is_forward(&rules, Some(spec), Some(imp)) && !is_forward(&rules, Some(imp), Some(spec)));
        assert!(!is_forward(&rules, None, Some(spec)) && !is_forward(&rules, Some(gone), Some(spec)) && !is_forward(&rules, Some(spec), Some(gone)));
        assert_eq!(label_of(&rules, gone), "gone");

        // 並べ替えた・減らした並びでは、その並びで決まる
        let custom = vec![stage("build", "作る", &["tests"]), stage("plan", "計画", &["goal"])];
        let (build, plan) = (custom[0].phase, custom[1].phase);
        assert_eq!(phases_to_pass(&custom, build, None), vec![build, plan]);
        assert!(is_forward(&custom, Some(build), Some(plan)));
    }

    #[test]
    fn going_back_clears_the_target_and_later_stages_but_going_forward_clears_nothing() {
        let rules = default_rules();
        assert!(checks_to_clear(&rules, Some(DevPhase::Spec), DevPhase::Implementation).is_empty());
        let back = checks_to_clear(&rules, Some(DevPhase::Qa), DevPhase::Implementation);
        assert_eq!(back, vec![DevPhase::Implementation, DevPhase::Qa, DevPhase::Review]);
        let gone = DevPhase::parse("gone").unwrap();
        assert!(checks_to_clear(&rules, None, DevPhase::Qa).is_empty() && checks_to_clear(&rules, Some(gone), DevPhase::Spec).is_empty(), "付けるだけなら消さない");
    }

    #[test]
    fn acceptance_needs_every_item_of_every_passing_phase_to_be_ok() {
        let mut rules = default_rules();
        rules[2].acceptance.truncate(1); // screens だけ
        let passing = [DevPhase::Design];
        assert!(accept(&rules, &passing, None, vec![]).unwrap_err().to_string().contains("design:screens（"), "足りない項目は出し直せる id で示す");
        let res = accept(&rules, &passing, None, vec![ok("design:screens")]).unwrap();
        assert_eq!((res[0].1[0].title.as_str(), res[0].1[0].id.as_str()), ("画面と操作の流れが決まっている", "screens"));
        assert!(results_text(&rules, &res).contains("✓ UI/UX 画面と操作の流れが決まっている: 本文に記載"));

        let mut ng = ok("design:screens");
        ng.status = CheckStatus::Ng;
        ng.fix = "空の時の表示を決める".into();
        assert!(accept(&rules, &passing, None, vec![ng]).unwrap_err().to_string().contains("直してから進める"));
        let mut human = ok("design:screens");
        human.status = CheckStatus::Human;
        human.fix = "デザイナーに確認".into();
        let err = accept(&rules, &passing, None, vec![human]).unwrap_err().to_string();
        assert!(err.contains("phase と acceptance を付けずに state=needs_you"), "{err}");
        let err = accept(&rules, &passing, None, vec![ok("design:screens"), ok("qa:exercised")]).unwrap_err().to_string();
        assert!(err.contains("qa:exercised"), "{err}");
    }

    #[test]
    fn a_refused_submission_still_yields_the_results_that_were_written_properly() {
        let rules = default_rules();
        let mut ng = ok("spec:done_criteria");
        ng.status = CheckStatus::Ng;
        ng.fix = "完了条件にテストを対応させる".into();
        let mut vague = ok("spec:compat");
        vague.evidence = " ".into();
        let ex = examine(&rules, &[DevPhase::Spec, DevPhase::Design], None, vec![ok("spec:behavior"), ng, vague, ok("typo:x")]);
        let got: Vec<(&str, CheckStatus)> = ex.results[0].1.iter().map(|r| (r.id.as_str(), r.status)).collect();
        assert_eq!(got, [("behavior", CheckStatus::Ok), ("done_criteria", CheckStatus::Ng)], "書き方の足りない項目は結果にしない");
        assert_eq!((ex.results[1].0, ex.results[1].1.len()), (DevPhase::Design, 0));
        let err = ex.accepted().unwrap_err().to_string();
        for want in ["typo:x", "spec:compat に checked", "spec:done_criteria（完了条件がテストで確かめられる）を満たしていない", "design:screens（"] {
            assert!(err.contains(want), "{want} が無い: {err}");
        }
        assert_eq!(DevPhase::parse("typo"), DevPhase::parse("typo"), "書き間違いの id を比べるだけで落ちない");
    }

    #[test]
    fn items_limited_to_other_repos_and_disabled_ones_are_not_required() {
        let mut rules = default_rules();
        rules[2].acceptance.truncate(1); // screens だけ
        rules[2].acceptance[0].repos = vec!["o/mobile-app".into()];
        assert!(accept(&rules, &[DevPhase::Design], Some(("o/api", "api")), vec![]).is_ok());
        assert!(accept(&rules, &[DevPhase::Design], Some(("o/mobile-app", "mobile-app")), vec![]).is_err(), "owner/name でも当たる");
        rules[2].acceptance[0].repos = vec!["mobile-app".into()];
        assert!(accept(&rules, &[DevPhase::Design], Some(("o/mobile-app", "mobile-app")), vec![]).is_err(), "name でも当たる");
        // リポジトリが分からない時は落とさない
        assert!(accept(&rules, &[DevPhase::Design], None, vec![]).is_err());
        rules[2].acceptance[0].enabled = false;
        assert!(accept(&rules, &[DevPhase::Design], None, vec![]).is_ok());
    }

    #[test]
    fn owner_and_name_come_from_https_and_ssh_remotes() {
        for url in ["https://github.com/acme/api.git", "git@github.com:acme/api.git", "ssh://git@github.com/acme/api", "https://github.com/acme/api/"] {
            assert_eq!(owner_name_of_remote(url).as_deref(), Some("acme/api"), "{url}");
        }
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(repo_of(dir.path()), None, "git でなければ分からない（絞った項目も求める）");
        let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).status().unwrap().success());
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "git@github.com:acme/mobile-app.git"]);
        assert_eq!(repo_of(dir.path()), Some(("acme/mobile-app".into(), "mobile-app".into())));
    }

    fn edit(v: serde_json::Value) -> TypeEdit {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn editing_one_type_leaves_the_fields_and_items_it_was_not_given() {
        let types = default_rules();
        let (rules, phase) = edit_type(&types, edit(serde_json::json!({ "phase": "implementation", "cautions": "在庫の引き当てを二重にしない。" }))).unwrap();
        assert_eq!(phase, Some(DevPhase::Implementation));
        let (before, after) = (rule_of(&types, DevPhase::Implementation).unwrap(), rule_of(&rules, DevPhase::Implementation).unwrap());
        assert_eq!(after.cautions, "在庫の引き当てを二重にしない。");
        assert_eq!((&after.label, &after.workflow, &after.acceptance, after.verifier), (&before.label, &before.workflow, &before.acceptance, before.verifier));
        let others = |rs: &[PhaseRule]| rs.iter().filter(|r| r.phase != DevPhase::Implementation).cloned().collect::<Vec<_>>();
        assert_eq!(others(&rules), others(&types), "ほかの型は触らない");
        assert_eq!(ids(&rules), ids(&types), "並びも変わらない");

        // 項目: 書いた欄だけ変わり、消した項目の id は足した項目に使い回さない
        let types = vec![stage("pack", "梱包", &["item_1", "label"]), review_rule(checklist::default_items())];
        let (rules, _) = edit_type(
            &types,
            edit(serde_json::json!({
                "phase": "pack",
                "update_acceptance": [{ "id": "label", "how": "送り状の宛名を注文と突き合わせる", "enabled": false }],
                "remove_acceptance": ["item_1"],
                "add_acceptance": [{ "title": "緩衝材が入っている", "how": "箱を振って確かめる" }, { "title": "納品書が入っている" }],
            })),
        )
        .unwrap();
        let items: Vec<(&str, &str, &str, bool)> = rules[0].acceptance.iter().map(|i| (i.id.as_str(), i.title.as_str(), i.how.as_str(), i.enabled)).collect();
        assert_eq!(
            items,
            [
                ("label", "label の項目", "送り状の宛名を注文と突き合わせる", false),
                ("item_2", "緩衝材が入っている", "箱を振って確かめる", true),
                ("item_3", "納品書が入っている", "", true),
            ]
        );
    }

    #[test]
    fn a_new_type_gets_its_id_from_belph_and_needs_a_name() {
        let types = vec![stage("stage_1", "検品", &[]), review_rule(checklist::default_items())];
        let (rules, phase) = edit_type(&types, edit(serde_json::json!({ "label": " 発送 ", "workflow": "送り状を作る。", "add_acceptance": [{ "title": "追跡番号がある" }] }))).unwrap();
        let added = rules.last().unwrap();
        assert_eq!(phase.map(DevPhase::as_str), Some("stage_2"), "今ある id とは重ねない");
        assert_eq!((added.phase.as_str(), added.label.as_str(), added.workflow.as_str(), added.verifier), ("stage_2", "発送", "送り状を作る。", Verifier::Worker));
        assert_eq!(added.acceptance.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["item_1"]);
        assert_eq!(rules[..2], types[..], "今ある型は触らない");

        assert!(edit_type(&types, edit(serde_json::json!({ "workflow": "名前が無い" }))).unwrap_err().to_string().contains("label"));
        assert!(edit_type(&types, edit(serde_json::json!({ "label": "  " }))).unwrap_err().to_string().contains("label"));
    }

    #[test]
    fn a_type_can_be_removed_except_the_review_and_unknown_ids_are_refused() {
        let types = default_rules();
        let (rules, phase) = edit_type(&types, edit(serde_json::json!({ "phase": "design", "remove": true }))).unwrap();
        assert_eq!((ids(&rules), phase), (vec!["requirements", "spec", "implementation", "qa", "review"], None));

        let err = |v: serde_json::Value| edit_type(&types, edit(v)).unwrap_err().to_string();
        assert!(err(serde_json::json!({ "phase": "review", "remove": true })).contains("レビューの型は消せません"));
        assert!(err(serde_json::json!({ "remove": true })).contains("消す型の id"));
        assert!(err(serde_json::json!({ "phase": "shipping", "cautions": "x" })).contains("段階の型 shipping はありません"));
        assert!(err(serde_json::json!({ "phase": "qa", "label": "" })).contains("名前がありません"));
        assert!(err(serde_json::json!({ "phase": "qa", "update_acceptance": [{ "id": "nope", "how": "x" }] })).contains("nope はありません"));
        assert!(err(serde_json::json!({ "phase": "qa", "remove_acceptance": ["nope"] })).contains("nope はありません"));
        assert!(err(serde_json::json!({ "phase": "qa", "add_acceptance": [{ "title": " " }] })).contains("項目名がありません"));
    }

    #[test]
    fn gate_and_fix_tasks_are_not_governed_by_phase_rules() {
        let mut t = crate::models::Task {
            pstack_active: false,
            brief: None,
            id: 1, title: "t".into(), detail: String::new(), status: crate::models::TaskStatus::Todo, executor: crate::models::Executor::Background,
            status_line: String::new(), activity: String::new(), blocker: None, needs: None, result: None, source: "github".into(), source_url: None,
            cwd: None, session_id: None, priority: 1, due: None, cost_usd: 0.0, created_at: String::new(), updated_at: String::new(), rank: 1.0,
            phase: Some(DevPhase::Qa),
            plan: Some(default_rules()),
        };
        assert!(governed(&t));
        t.source = crate::gate::SOURCE_GATE.into();
        assert!(!governed(&t));
        t.source = crate::gate::SOURCE_FIX.into();
        assert!(!governed(&t));
        t.source = "github".into();
        t.plan = Some(vec![]);
        assert!(!governed(&t), "段階を踏まないと決めた仕事");
        t.plan = None;
        assert!(!governed(&t), "踏む段階がまだ決まっていない仕事");
    }
}
