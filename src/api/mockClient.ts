// ブラウザ単体（vite dev）とテストで使うモック。デモデータで画面を確認できるようにする。
// 実データは含めない（すべて架空）。

import type { BackendEvents, EventName, BelphClient } from "./client";
import type {
  Approval,
  AutomationRun,
  ChatMessage,
  CheckStatus,
  ChecklistItem,
  ClaudeSession,
  Mode,
  OnboardingStep,
  ChecksView,
  PhaseRule,
  TaskCheck,
  PrCheck,
  Settings,
  Snapshot,
  Catalog,
  Task,
  TaskEvent,
  Workflow,
  WorkflowNode, PersonalizeShow } from "./types";
import fixture from "./workflowFixture.json";

const iso = (minutesAgo: number) => new Date(Date.now() - minutesAgo * 60_000).toISOString();

function task(partial: Partial<Task> & Pick<Task, "id" | "title" | "status">): Task {
  return {
    detail: "",
    executor: "background",
    statusLine: "",
    activity: "",
    blocker: null,
    needs: null,
    result: null,
    source: "chat",
    sourceUrl: null,
    cwd: null,
    sessionId: null,
    priority: 1,
    due: null,
    costUsd: 0,
    createdAt: iso(120),
    updatedAt: iso(5),
    rank: partial.id,
    phase: null,
    // 段階を踏まない仕事（調査・返信など）
    plan: [],
    ...partial,
  };
}

/** 段階の型から、仕事が踏む並びを作る（架空のデータ用） */
const planOf = (...ids: string[]): PhaseRule[] => ids.map((id) => demoPhaseRules().find((r) => r.phase === id)!);

/** PR ビューの確認用: 工程ごとに PR が並ぶレビュー・修正タスク（架空） */
export function demoFactoryTasks(): Task[] {
  const pr = (n: number) => `https://github.com/example/api/pull/${n}`;
  const gate = (id: number, n: number, prTitle: string, partial: Partial<Task> & Pick<Task, "status">) =>
    task({
      id,
      title: `レビュー api#${n} ${prTitle}`.trimEnd(),
      source: "pr_gate",
      sourceUrl: pr(n),
      rank: 100 + id,
      phase: "review",
      plan: planOf("review"),
      ...partial,
    });
  return [
    gate(31, 120, "feat: 通知を宛先の区分ごとに配信する", {
      status: "done",
      result:
        "マージ可（head 4f2a9c1）。宛先の区分ごとの配信を e2e で確認。旧クライアントは区分を送らず従来どおり全員に届く。切り戻しは feature flag notify_segment を OFF\n懸念: 人間の承認待ち",
    }),
    gate(32, 118, "fix: 通知メールの送信漏れ", {
      status: "blocked",
      statusLine: "要修正 → #41 で修正中",
      blocker: "修正待ち: #41（2回目）",
    }),
    task({
      id: 40,
      title: "修正 api#118 fix: 通知メールの送信漏れ",
      status: "done",
      executor: "desktop",
      source: "pr_fix",
      sourceUrl: `${pr(118)}#belph-fix-1`,
      result: "指摘2件を修正して push",
    }),
    task({
      id: 41,
      title: "修正 api#118 fix: 通知メールの送信漏れ",
      status: "running",
      executor: "desktop",
      source: "pr_fix",
      sourceUrl: `${pr(118)}#belph-fix-2`,
      statusLine: "Claude Desktop で作業中",
      activity: "go test ./usecase/...",
    }),
    gate(33, 121, "chore: Go 1.24 に上げる", {
      status: "running",
      statusLine: "CI と差分を確認中",
      activity: "gh pr checks 121",
    }),
    gate(34, 122, "feat: 管理画面に CSV 出力を足す", {
      status: "todo",
      statusLine: "head 9c0de12 の確認待ち",
    }),
    gate(35, 110, "refactor: 決済の再試行をキューに移す", {
      status: "needs_you",
      needs: "3回直しても確認が通りません。指摘を見て進め方を決めてください",
    }),
    // 開発のチケット #12 が出した PR のレビュー（開発ビューでは #12 の行のレビューの段階に、PR ビューでは app#482 の行に載る）
    task({
      id: 37,
      title: "レビュー app#482 fix: レビュー指摘に対応",
      status: "todo",
      statusLine: "head 1b2c3d4 の確認待ち",
      source: "pr_gate",
      sourceUrl: "https://github.com/example/app/pull/482",
      rank: 137,
    }),
    gate(36, 101, "", {
      status: "done",
      result: "PR はマージかクローズされました",
      updatedAt: iso(300),
    }),
  ];
}

/** 検品のチェックリスト（架空の例。実際の初期値はバックエンドの checklist.rs） */
export function demoChecklist(): ChecklistItem[] {
  const item = (id: string, title: string, how: string, repos: string[] = []): ChecklistItem => ({
    id,
    title,
    how,
    repos,
    enabled: true,
  });
  return [
    item("outcome", "アウトカムを満たす", "要件ごとに、満たすコード・テスト・動作確認を対応させる"),
    item(
      "system",
      "システム全体で壊れない（クライアント・API・バッチ）",
      "変更した API を使う側のリポジトリを検索し、呼び出し箇所ごとに今のクライアントと旧版で壊れないことを確かめる",
    ),
    item(
      "release",
      "リリース順序と切り戻しを説明できる",
      "旧クライアントへの影響・リリース順序・切り戻しが PR 説明にあり、実態と合う",
    ),
    item("tests_ci", "テストと CI", "gh pr checks が全て通り、追加したコードがテストで押さえられている"),
    item("screens", "画面の before / after", "見た目の変更は before / after のスクリーンショットを PR に貼る", ["example/web"]),
    item("pr_body", "PR 説明に検証の記録がある", "PR 説明の「## 確認」に、各項目を何をどう確かめたかと結果が書かれている"),
  ];
}

/** 工程ごとの決まり（架空の例。実際の初期値はバックエンドの phases.rs） */
export function demoPhaseRules(): PhaseRule[] {
  const item = (id: string, title: string, how: string): ChecklistItem => ({ id, title, how, repos: [], enabled: true });
  return [
    {
      phase: "requirements",
      label: "要求整理",
      verifier: "worker",
      workflow: "出どころとコードを読み、アウトカムと範囲・範囲外を書く",
      cautions: "依頼文の前提は古いことがある",
      acceptance: [item("outcome", "アウトカムが一文で書かれている", "誰の何がどう変わるかを一文で書く")],
    },
    {
      phase: "spec",
      label: "詳細要件",
      verifier: "worker",
      workflow: "振る舞い・境界条件と、テストで確かめられる完了条件を決める",
      cautions: "",
      acceptance: [item("behavior", "振る舞いと境界条件が列挙されている", "経路ごとにどうなるべきかを書く")],
    },
    { phase: "design", label: "UI/UX", verifier: "worker", workflow: "画面と操作の流れを決める", cautions: "頼まれていない画面の変更をしない", acceptance: [] },
    {
      phase: "implementation",
      label: "実装",
      verifier: "worker",
      workflow: "コードとテストを書き、PR を出す",
      cautions: "",
      acceptance: [item("tests", "テストと lint が通る", "コマンドと結果を書く")],
    },
    {
      phase: "qa",
      label: "QA",
      verifier: "worker",
      workflow: "CI を待ち、動作確認する",
      cautions: "",
      acceptance: [item("ci", "CI が全て通っている", "gh pr checks の結果"), item("verified", "完了条件を動作確認で確かめた", "確かめた手順と結果を書く")],
    },
    {
      phase: "review",
      label: "レビュー",
      verifier: "reviewer",
      workflow: "作った役とは別の会話のレビュアーが、PR の今の head を項目ごとに確かめる",
      cautions: "",
      acceptance: demoChecklist(),
    },
  ];
}

/** 受け入れ要件の結果（架空）。開発のチケットが出した根拠と、PR ごとのレビューの結果を、段階ごとの項目にして返す */
export function demoChecks(): ChecksView {
  const at = iso(30);
  const own = (taskId: number, phase: string, id: string, title: string, status: CheckStatus, checked: string, evidence: string, fix = ""): TaskCheck => ({
    taskId,
    phase,
    id,
    title,
    status,
    checked,
    evidence,
    fix,
    at,
    head: null,
    stale: false,
  });
  const reviews = Object.values(demoPrChecks()).flatMap((c) =>
    c.items.map((i): TaskCheck => ({ ...i, taskId: c.taskId, phase: "review", at: c.createdAt, head: c.head, stale: c.taskId === 34 })),
  );
  return {
    checks: [
      own(12, "requirements", "outcome", "アウトカムが一文で書かれている", "ok", "Issue #482 の本文と照らした", "レビュー指摘の3件を直し、指摘した人が再確認できる状態にする"),
      own(12, "spec", "behavior", "振る舞いと境界条件が列挙されている", "ok", "指摘ごとに経路を書き出した", "空・権限なし・既存データの3経路を PR 説明に列挙"),
      own(12, "implementation", "tests", "テストと lint が通る", "ok", "pnpm lint && pnpm test を実行", "lint 0件・テスト 212件 pass"),
      own(12, "qa", "ci", "CI が全て通っている", "ng", "gh pr checks 482 を実行", "e2e (chromium) が 1件 fail", "e2e の待ち時間の指定を直して push し、CI を待つ"),
      own(9, "requirements", "outcome", "アウトカムが一文で書かれている", "ok", "依存の更新一覧と照らした", "脆弱性の警告が出ている依存 4件を解消する"),
      own(9, "spec", "behavior", "振る舞いと境界条件が列挙されている", "human", "更新案を作った", "メジャー更新 2件は破壊的変更を含む", "メジャー更新を含めるかを決める"),
      ...reviews,
    ],
    links: [{ taskId: 12, gateTaskId: 37 }],
    gates: [
      { taskId: 31, prUrl: "https://github.com/example/api/pull/120", head: "4f2a9c1", rounds: 0, fixTaskId: null, summary: "api と web・app の呼び出し元を確認した" },
      { taskId: 32, prUrl: "https://github.com/example/api/pull/118", head: "77d0e2a", rounds: 2, fixTaskId: 41, summary: "api と web の呼び出し元を確認した" },
    ],
  };
}

/** PR ごとのレビューの結果（架空） */
export function demoPrChecks(): Record<number, PrCheck> {
  const base = { prUrl: "", createdAt: iso(20) };
  const r = (id: string, title: string, status: CheckStatus, checked: string, evidence: string, fix = "") => ({
    id,
    title,
    status,
    checked,
    evidence,
    fix,
  });
  const outcome = (status: CheckStatus, evidence: string) =>
    r("outcome", "アウトカムを満たす", status, "Issue の完了条件と e2e テストを突き合わせて実行", evidence);
  const tests = r(
    "tests_ci",
    "テストと CI",
    "ok",
    "gh pr checks と、worktree で go test ./... を実行",
    "CI 13件 success。追加した分岐はすべてテストが通る",
  );
  return {
    31: {
      ...base,
      id: 1,
      taskId: 31,
      head: "4f2a9c1",
      summary: "api と web・app の呼び出し元を確認した",
      items: [
        outcome("ok", "区分ごとの配信を e2e（TestNotifySegment）で確認"),
        r(
          "system",
          "システム全体で壊れない（クライアント・API・バッチ）",
          "ok",
          "web・app の clone で NotifySegment を git grep",
          "web: src/notify/api.ts:12 の1箇所。区分を送らない旧版は従来どおり全員に届く",
        ),
        r(
          "release",
          "リリース順序と切り戻しを説明できる",
          "human",
          "PR 説明とフラグの定義を読んだ",
          "切り戻しは flag を OFF にするだけで済むことを PR 説明と定義で確かめた",
          "本番の Remote Config で notify_segment の初期値が OFF になっているかを見る。本番の設定は修正役にも確認役にも読めない",
        ),
        tests,
        r(
          "pr_body",
          "PR 説明に検証の記録がある",
          "ok",
          "PR 説明の「## 確認」を各項目と照らした",
          "全項目の確かめ方と結果があり、実態と合う",
        ),
      ],
    },
    32: {
      ...base,
      id: 2,
      taskId: 32,
      head: "77d0e2a",
      summary: "api と web の呼び出し元を確認した",
      items: [
        outcome("ok", "go test ./usecase/... が通り、完了条件の3点を満たす"),
        r(
          "system",
          "システム全体で壊れない（クライアント・API・バッチ）",
          "ng",
          "web の clone で ListItems を git grep",
          "web の20画面が ListItems を呼ぶ。権限が無い利用者はすべての画面でエラーになる",
          "PR 説明の影響範囲に20画面を書き、権限が無い場合の扱いを決めてテストを足す",
        ),
        r(
          "release",
          "リリース順序と切り戻しを説明できる",
          "ok",
          "マイグレーションと PR 説明を読んだ",
          "列の追加のみで、切り戻しはデプロイの巻き戻しで足りる",
        ),
        tests,
        r(
          "pr_body",
          "PR 説明に検証の記録がある",
          "ng",
          "PR 説明を読んだ",
          "「## 確認」の節が無い",
          "「## 確認」を足し、項目ごとに何をどう確かめたかと結果を書く",
        ),
      ],
    },
    34: {
      ...base,
      id: 4,
      taskId: 34,
      head: "5aa01b2",
      summary: "前の push の確認",
      items: [
        outcome("ok", "完了条件を満たす"),
        tests,
        r("pr_body", "PR 説明に検証の記録がある", "ng", "PR 説明を読んだ", "「## 確認」が無い", "「## 確認」を足す"),
      ],
    },
    35: {
      ...base,
      id: 3,
      taskId: 35,
      head: "1b7e3f0",
      summary: "3回目の確認。システム全体の指摘が直っていない",
      items: [
        outcome("ok", "完了条件を満たす"),
        r(
          "system",
          "システム全体で壊れない（クライアント・API・バッチ）",
          "ng",
          "web の clone で GetItem を git grep",
          "旧版のアプリ（3.2 以前）が item_type を必須で読む。空で返すと落ちる",
          "旧版向けに既定値を返すか、強制アップデートの後に出す",
        ),
        r("release", "リリース順序と切り戻しを説明できる", "human", "PR 説明を読んだ", "強制アップデートの時期は人が決める"),
        tests,
        r("pr_body", "PR 説明に検証の記録がある", "ok", "PR 説明の「## 確認」を読んだ", "各項目の記録がある"),
      ],
    },
  };
}

export function demoSnapshot(): Snapshot {
  const tasks: Task[] = [
    task({
      id: 12,
      title: "PR #482 のレビュー指摘に対応",
      status: "running",
      statusLine: "指摘3件中2件を修正済み",
      activity: "pnpm test",
      source: "github",
      sourceUrl: "https://github.com/example/app/pull/482",
      sessionId: "11111111-1111-4111-8111-111111111111",
      priority: 2,
      costUsd: 0.42,
      phase: "qa",
      // 大きめの仕事: 要求から QA まで踏み、最後に別のレビュアーが PR を確かめる
      plan: planOf("requirements", "spec", "design", "implementation", "qa", "review"),
    }),
    task({
      id: 13,
      title: "週次レポートの下書き",
      status: "running",
      statusLine: "先週分の数字を集計中",
      activity: "bq query …",
      source: "routine",
      sessionId: "22222222-2222-4222-8222-222222222222",
    }),
    task({
      id: 9,
      title: "依存ライブラリの更新",
      status: "needs_you",
      statusLine: "更新案ができました",
      needs: "メジャー更新を含めるか決めてください",
      source: "github",
      phase: "spec",
      // 小さめの仕事: 画面は変えないので UI/UX は踏まず、QA も踏まない
      plan: planOf("requirements", "spec", "implementation", "review"),
      sessionId: "33333333-3333-4333-8333-333333333333",
    }),
    task({
      id: 15,
      title: "本番エラー通知の調査",
      status: "blocked",
      statusLine: "ログの閲覧権限待ち",
      blocker: "ログ基盤の閲覧権限がまだ付与されていない",
      source: "slack",
      priority: 2,
    }),
    task({
      id: 16,
      title: "#dev-help の質問に回答",
      status: "todo",
      statusLine: "次に着手予定",
      source: "slack",
      sourceUrl: "https://example.slack.com/archives/C000/p000",
    }),
    task({
      id: 17,
      title: "定例のアジェンダ確認",
      status: "todo",
      executor: "human",
      statusLine: "15時の定例前に",
      due: "2026-10-13",
    }),
    task({
      id: 8,
      title: "Issue #301 の再現手順を整理",
      status: "done",
      statusLine: "完了",
      result: "再現手順と原因候補を Issue にまとめた",
      source: "github",
      updatedAt: iso(40),
    }),
  ];
  const approvals: Approval[] = [
    {
      id: "a-1",
      taskId: 12,
      requester: "worker",
      toolName: "Bash",
      input: { command: "git push origin fix/review-482" },
      summary: "Bash: git push origin fix/review-482",
      status: "pending",
      createdAt: iso(1),
      decidedAt: null,
    },
  ];
  const chat: ChatMessage[] = [
    { id: 1, role: "user", text: "今日のタスクを進めて", at: iso(30) },
    {
      id: 2,
      role: "activity",
      text: "GitHub と Slack からタスクを収集",
      at: iso(30),
    },
    {
      id: 3,
      role: "activity",
      text: "タスクを追加: #dev-help の質問に回答",
      at: iso(29),
    },
    {
      id: 4,
      role: "assistant",
      text: "新しいタスクを1件追加しました。レビュー対応と週次レポートを実行中です。\n#9 依存ライブラリの更新は、メジャー更新を含めるか判断が必要です。",
      at: iso(29),
    },
  ];
  const sessions: ClaudeSession[] = [
    {
      sessionId: "11111111-1111-4111-8111-111111111111",
      pid: 1001,
      cwd: "/Users/you/project/app",
      kind: "background",
      name: "Belph #12",
      status: "busy",
      startedAt: Date.now() - 20 * 60_000,
      taskId: 12,
    },
    {
      sessionId: "44444444-4444-4444-8444-444444444444",
      pid: 1002,
      cwd: "/Users/you/project/other",
      kind: "interactive",
      name: "別の作業",
      status: "idle",
      startedAt: Date.now() - 90 * 60_000,
      taskId: null,
    },
  ];
  const settings: Settings = {
    agentProvider: "claude_code",
    claudeCodeModel: null,
    codexModel: null,
    openCodeModel: null,
    onboardingDone: true,
    onboardingChapter: 4,
    workProfile: "",
    defaultCwd: null,
    autopilot: true,
    maxParallel: 3,
    secretaryModel: null,
    workerModel: null,
    secretarySessionId: null,
    pstack: false,
    desktopSessions: false,
    phaseRules: demoPhaseRules(),
    autoPrompts: { autonomy: "" },
  };
  return {
    tasks,
    approvals,
    chat,
    sessions,
    settings,
    engine: {
      startupAgent: null,
      secretaryBusy: false,
      agents: {},
      rateLimitUtilization: 0.18,
      lastError: null,
      lastBeatAt: iso(2),
      lastWakeAt: iso(25),
      lastWakeReason: "収集役: PR belph#12「ハートビート」 の CI: PENDING → FAILURE",
      drive: { pushed: 9, handedOff: 2, retried: 1, unblocked: 3, humanReplies: 4 },
      nodes: { every_5min: iso(1), github: iso(1), collector: iso(25), settled: iso(14), pushable: iso(14), push_cap: iso(14), pusher: iso(14), arrived: iso(0), startable: iso(0) },
    },
    defaultAutoPrompts: {
      autonomy: "- 自分で確かめられることは人に聞かず、自分で確かめる。",
    },
    workflow: structuredClone(fixture.defaultWorkflow as unknown as Workflow),
    defaultWorkflow: structuredClone(fixture.defaultWorkflow as unknown as Workflow),
    workflowCatalog: fixture.catalog as Catalog,
  };
}

/** 初期設定から始まるデモ: 初回の起動と同じく、何も決まっておらず、チャットも空 */
export function demoFirstRun(s: Snapshot): Snapshot {
  return { ...s, chat: [], settings: { ...s.settings, onboardingDone: false, onboardingChapter: 0 } };
}

/** 対話の1手に対する、デモのアシスタントの動き */
interface Turn {
  reply: string;
  /** 応答の前にチャットに出る、道具の実行の行 */
  activity?: string;
  /** 設定・図の変更 */
  apply?: () => void;
}

const POLICY_LINE = "- 本番のデータを読む・書く操作は行わず、必要になったら理由を添えて人に回す";
const CAUTION_LINE = "金額は整数の円で計算する。小数を使わない";
/** 対話で足すステップ。PR のレビューの入口につなぐ */
const CHECK_STEP: WorkflowNode = {
  id: "check_orders",
  kind: "agent",
  title: "検査役: 注文データを検査する",
  config: { session: "new", prompt: "PR が変える注文データの項目を挙げ、金額と数量が壊れていないかを確かめてください。" },
  x: 238,
  y: 220,
  enabled: true,
  parent: "pr_loop",
};
const CHECK_STEP_FROM = "pr_in";
/** ステップを足してほしいという文。「足さずに」のような、足さない話は当てない */
const asksToAdd = (text: string) => /足(し|す|せ)/.test(text);
const TESTS_HOW = "変えた関数ごとに、それを確かめるテストの名前を挙げる。テストと lint を実行し、コマンドと結果を書く。";

/** 業務の説明の「## 」見出しの節を書き換える。無ければ末尾に足す */
function withSection(doc: string, heading: string, body: string): string {
  const sections = doc.split(/^(?=## )/m).map((x) => x.trim()).filter(Boolean);
  const section = `${heading}\n${body}`;
  const at = sections.findIndex((x) => x.split("\n")[0] === heading);
  if (at >= 0) sections[at] = section;
  else sections.push(section);
  return sections.join("\n\n");
}

type Handlers = { [E in EventName]?: Set<(payload: BackendEvents[E]) => void> };

export interface MockClient extends BelphClient {
  /** テスト用: イベントを流す */
  emit<E extends EventName>(event: E, payload: BackendEvents[E]): void;
  /** テスト用: 呼ばれた操作の記録 */
  calls: { method: string; args: unknown[] }[];
  /** テスト用: getChecks が返す受け入れ要件の結果（書き換えると次の読み直しから変わる） */
  checks: ChecksView;
  /** テスト用: getAutomationRuns が返す実行の記録 */
  runs: AutomationRun[];
}

export function createMockClient(initial: Snapshot = demoSnapshot(), mode?: Mode): MockClient {
  const state: Snapshot = structuredClone(initial);
  const handlers: Handlers = {};
  const calls: { method: string; args: unknown[] }[] = [];
  let nextChatId = 1000;
  // 受け入れ要件の結果。テストは返ってきた client.checks を書き換えて差し替える
  const checks: ChecksView = demoChecks();
  const runs: AutomationRun[] = [];

  const emit = <E extends EventName>(event: E, payload: BackendEvents[E]) => {
    (handlers[event] as Set<(p: BackendEvents[E]) => void> | undefined)?.forEach((h) => h(payload));
  };
  const record = (method: string, ...args: unknown[]) => calls.push({ method, args });
  const now = () => new Date().toISOString();
  const say = (role: ChatMessage["role"], text: string) => {
    const msg: ChatMessage = { id: nextChatId++, role, text, at: now() };
    state.chat.push(msg);
    emit("chat-message", msg);
  };
  // アシスタントへは1通ずつ渡す。応答中に来た分は、前の応答が終わってから始める
  const waiting: (() => void)[] = [];
  let lastTurn = 0;
  /** アシスタントの応答を少しずつ流してから、チャットに足す。before は、応答の文の前に済ませる道具の実行。
   *  turn は、設定の対話の手の番号 */
  const respond = (reply: string, before?: () => void, turn?: number) => {
    if (state.engine.secretaryBusy) {
      waiting.push(() => respond(reply, before, turn));
      return;
    }
    state.engine.secretaryBusy = true;
    if (turn !== undefined) state.engine.onboardingTurn = { id: turn, since: state.chat[state.chat.length - 1]?.id ?? 0, done: false };
    emit("engine-changed", structuredClone(state.engine));
    for (let i = 1; i <= reply.length; i += 4) {
      const partial = reply.slice(0, i);
      setTimeout(() => emit("chat-stream", { text: partial }), 30 * i);
    }
    setTimeout(
      () => {
        before?.();
        emit("chat-stream", { text: "" });
        say("assistant", reply);
        state.engine.secretaryBusy = false;
        if (turn !== undefined && state.engine.onboardingTurn) state.engine.onboardingTurn.done = true;
        emit("engine-changed", structuredClone(state.engine));
        waiting.shift()?.();
      },
      30 * reply.length + 100,
    );
  };

  const saveSettings = (patch: Partial<Settings>) => {
    Object.assign(state.settings, patch);
    emit("settings-changed", structuredClone(state.settings));
  };
  const saveProfile = (sections: [string, string][], rest: Partial<Settings> = {}) =>
    saveSettings({ workProfile: sections.reduce((doc, [heading, body]) => withSection(doc, heading, body), state.settings.workProfile), ...rest });
  /** 段階の型を1つだけ直す。型が無ければ何もしない */
  const editStage = (phase: string, edit: (rule: PhaseRule) => void) => {
    const rules = structuredClone(state.settings.phaseRules);
    const rule = rules.find((r) => r.phase === phase);
    if (!rule) return;
    edit(rule);
    saveSettings({ phaseRules: rules });
  };
  const addItem = (phase: string, id: string, title: string, how: string) =>
    editStage(phase, (r) => {
      if (!r.acceptance.some((a) => a.id === id)) r.acceptance.push({ id, title, how, repos: [], enabled: true });
    });
  /** ノードを1つ無効にする。図に無いか、もう無効なら何もしない */
  const disableNode = (id: string) => {
    const node = state.workflow.nodes.find((n) => n.id === id);
    if (!node?.enabled) return false;
    node.enabled = false;
    emit("workflow-changed", structuredClone(state.workflow));
    return true;
  };
  /** ステップを1つ足して、線でつなぐ。つなぐ元が図に無いか、もう足してあれば何もしない */
  const addCheckStep = () => {
    const wf = state.workflow;
    if (!wf.nodes.some((n) => n.id === CHECK_STEP_FROM) || wf.nodes.some((n) => n.id === CHECK_STEP.id)) return false;
    wf.nodes.push(structuredClone(CHECK_STEP));
    wf.edges.push({ from: CHECK_STEP_FROM, port: "out", to: CHECK_STEP.id, toPort: "in" });
    emit("workflow-changed", structuredClone(wf));
    return true;
  };
  // 変更の対話で変えた物。終わりのまとめに使う
  const edited: { mid: string; last: string }[] = [];
  const ADDED_REPLY = "PR のレビューの前に、注文データを検査するステップを足しました。整理の「PR レビューを回す」の中にあります。";

  // 対話の1手ごとの、アシスタントの応答と設定の変更（架空。題材はネット書店の注文 API）
  const turns: Record<OnboardingStep, (text: string) => Turn> = {
    profile_guess: () => ({
      activity: "Claude の利用履歴を分析",
      reply: "Claude の利用履歴を見ると、ネット書店の注文 API の開発が中心のようです。合っていますか？",
    }),
    profile_role: () => ({
      activity: "プロフィールを保存",
      reply: "役割とタスクの出どころを書きました。",
      apply: () =>
        saveProfile([
          ["## 役割", "ネット書店の注文 API を開発するバックエンドエンジニア"],
          [
            "## タスクの出どころ",
            "GitHub: `gh search issues --repo acme/bookstore-api --assignee=@me --state=open` で自分に割り当てられた Issue を見て、Issue ごとにチケットを1件作る",
          ],
        ]),
    }),
    profile_routine: () => ({
      activity: "プロフィールを保存",
      reply: "ルーチンを書きました。",
      apply: () => saveProfile([["## ルーチン", "毎週月曜 10:00 に、先週の注文エラーを集計してレポートを作る"]]),
    }),
    profile_delegate: () => ({
      activity: "プロフィールを保存",
      reply: "業務の説明ができました。",
      apply: () =>
        saveProfile(
          [
            ["## 任せてよいこと・任せないこと", "任せる: 実装、テスト、PR の作成と指摘への対応\n任せない: 本番データを触る作業"],
            ["## 作業ディレクトリ", "/Users/me/project/bookstore-api"],
          ],
          { defaultCwd: "/Users/me/project/bookstore-api" },
        ),
    }),
    policy_carry: () => ({
      activity: "プロフィールを保存",
      reply: "さっき聞いた、本番のデータは自分でやる、を1行足しました。ほかに変えたい所はありますか？",
      apply: () => {
        const autonomy = state.settings.autoPrompts.autonomy || state.defaultAutoPrompts.autonomy;
        if (!autonomy.includes(POLICY_LINE)) saveSettings({ autoPrompts: { autonomy: `${autonomy}\n${POLICY_LINE}` } });
      },
    }),
    policy: () => ({ reply: "分かりました。自走方針は、今の内容のままにします。" }),
    // 足したいと言われたらステップを足し、ほかは PR のレビューを止める
    automation: (text) =>
      asksToAdd(text)
        ? { activity: "オートメーションを変更", reply: ADDED_REPLY, apply: addCheckStep }
        : {
            activity: "オートメーションを変更",
            reply: "AI による PR のレビューを止めました。いつでも戻せます。",
            apply: () => disableNode("pr_loop"),
          },
    stages_rules: () => ({
      activity: "段階の型を変更",
      reply: "実装の注意点に書きました。守られたかを確かめられるように、レビューの受け入れ要件にも1項目足しています。",
      apply: () => {
        editStage("implementation", (r) => {
          if (!r.cautions.includes(CAUTION_LINE)) r.cautions = [r.cautions, CAUTION_LINE].filter(Boolean).join("\n");
        });
        addItem("review", "integer_yen", "金額の計算に小数を使っていない", "金額を扱う変更を列挙し、整数の円で計算していることをコードとテストで確かめる。");
      },
    }),
    stages_examples: () => ({
      activity: "段階の型を変更",
      reply: "実装と詳細要件に、1項目ずつ足しました。",
      apply: () => {
        addItem(
          "implementation",
          "model_pr",
          "お手本の PR と同じ水準になっている",
          "acme/bookstore-api の PR『注文キャンセルの返金』と、説明の書き方とテストの粒度を比べ、同じ水準である根拠を書く",
        );
        addItem(
          "spec",
          "model_design",
          "お手本の設計書と同じ水準になっている",
          "acme/bookstore-api の docs/design/refund.md と、境界条件の洗い出し方を比べ、同じ水準である根拠を書く",
        );
      },
    }),
    stages_rest: () => ({ reply: "分かりました。段階は、今の内容のままにします。あとからは、開発の画面でいつでも直せます。" }),
    question: () => ({ reply: "ここで決めた内容は、あとから、右下の設定の「設定する」でいつでも変えられます。" }),
    // 困りごとの文から、直す設定を選ぶ
    edit: (text) => {
      if (asksToAdd(text))
        return {
          activity: "オートメーションを変更",
          reply: ADDED_REPLY,
          apply: () => {
            if (addCheckStep()) edited.push({ mid: "注文データを検査するステップを足し", last: "注文データを検査するステップを足しました。" });
          },
        };
      if (text.includes("止め"))
        return {
          activity: "オートメーションを変更",
          reply: "AI による PR のレビューを止めました。オートメーションの中では、整理のこのステップです。いつでも戻せます。",
          apply: () => {
            if (disableNode("pr_loop")) edited.push({ mid: "AI による PR のレビューを止め", last: "AI による PR のレビューを止めました。" });
          },
        };
      if (text.includes("テスト"))
        return {
          activity: "段階の型を変更",
          reply:
            "原因は、実装の受け入れ要件にありそうです。1つめの確かめ方が、テストと lint を実行する、だけなので、テストを足さなくても満たせます。変えた関数ごとに、それを確かめるテストの名前を書かせるように直しました。これでいいですか？",
          apply: () => {
            const first = state.settings.phaseRules.find((r) => r.phase === "implementation")?.acceptance[0];
            if (!first || first.how === TESTS_HOW) return;
            editStage("implementation", (r) => {
              r.acceptance[0].how = TESTS_HOW;
            });
            edited.push({ mid: "実装の受け入れ要件を1つ直し", last: "実装の受け入れ要件を1つ直しました。" });
          },
        };
      // 何も変えずに答える時も、話している設定の画面を出す
      if (text.includes("どこ") || text.includes("見せて")) {
        const show: PersonalizeShow = text.includes("レビュー") ? { part: "stages", phase: "review" } : text.includes("方針") ? { part: "autonomy" } : { part: "automation", node: "pr_loop" };
        return { reply: "この画面で直せます。変えたい所を言ってもらっても、ここで直接直してもらっても構いません。", apply: () => emit("personalize-show", show) };
      }
      return { reply: "分かりました。設定は、今の内容のままにします。" };
    },
    edit_end: () => {
      const done = edited.splice(0);
      if (done.length === 0) return { reply: "変えた物はありません。" };
      return { reply: `変えたのは${done.length}つです。${done.map((d, i) => (i < done.length - 1 ? `${d.mid}、` : d.last)).join("")}` };
    },
  };

  return {
    calls,
    checks,
    runs,
    emit,
    async getSnapshot() {
      return structuredClone(state);
    },
    async getAgentModels(provider) {
      record("getAgentModels", provider);
      return {
        claude_code: [{ id: "sonnet", label: "Sonnet" }],
        codex: [{ id: "sample-codex", label: "Codex モデル" }],
        open_code: [{ id: "sample-provider/sample-model", label: "sample-provider/sample-model" }],
      }[provider];
    },
    async checkAgentModel(provider) {
      record("checkAgentModel", provider);
      return {
        claude_code: state.settings.claudeCodeModel,
        codex: state.settings.codexModel,
        open_code: state.settings.openCodeModel,
      }[provider] ?? "";
    },
    async sendChat(text) {
      record("sendChat", text);
      const user: ChatMessage = {
        id: nextChatId++,
        role: "user",
        text,
        at: now(),
      };
      state.chat.push(user);
      emit("chat-message", user);
      respond("タスクに追加して着手します。");
    },
    async onboardingSay(step, asked, text) {
      record("onboardingSay", step, asked, text);
      const turn = turns[step];
      if (!turn) throw new Error(`知らない step です: ${step}`);
      if (asked !== null) say("assistant", asked);
      if (text !== null) say("user", text);
      const { reply, activity, apply } = turn(text ?? "");
      const id = ++lastTurn;
      respond(
        reply,
        () => {
          apply?.();
          if (activity) say("activity", activity);
        },
        id,
      );
      return id;
    },
    async finishOnboarding() {
      record("finishOnboarding");
      state.settings.onboardingDone = true;
      emit("settings-changed", { ...state.settings });
      const collects = state.settings.workProfile.trim() !== "";
      say(
        "assistant",
        `初期設定が終わりました。${collects ? "今ある仕事を集めています。集まった仕事はボードに出ます。" : ""}決めた内容は、右下の設定の「設定する」から、いつでも変えられます。`,
      );
      if (collects) say("activity", "タスクを収集");
      return { ...state.settings };
    },
    async decideApproval(id, allow, message) {
      record("decideApproval", id, allow, message);
      state.approvals = state.approvals.filter((a) => a.id !== id);
      emit("approvals-changed", structuredClone(state.approvals));
    },
    async getTaskEvents(taskId): Promise<TaskEvent[]> {
      record("getTaskEvents", taskId);
      return [
        {
          id: 1,
          taskId,
          at: iso(60),
          kind: "created",
          text: "GitHub から収集",
        },
        { id: 2, taskId, at: iso(50), kind: "status", text: "着手" },
        {
          id: 3,
          taskId,
          at: iso(10),
          kind: "progress",
          text: "指摘3件中2件を修正済み",
        },
      ];
    },
    async getChecks() {
      record("getChecks");
      return structuredClone(checks);
    },
    async getAutomationRuns() {
      record("getAutomationRuns");
      return structuredClone(runs);
    },
    async setTaskPlan(taskId, plan) {
      record("setTaskPlan", taskId, plan);
      const t = state.tasks.find((x) => x.id === taskId);
      if (!t) throw new Error(`タスク #${taskId} が見つかりません`);
      t.plan = structuredClone(plan);
      if (!plan.some((s) => s.phase === t.phase)) t.phase = plan[0]?.phase ?? null;
      emit("tasks-changed", structuredClone(state.tasks));
    },
    async moveTask(taskId, beforeId) {
      record("moveTask", taskId, beforeId);
      const t = state.tasks.find((x) => x.id === taskId);
      if (!t) throw new Error(`#${taskId} が見つかりません`);
      const others = state.tasks.filter((x) => x.id !== taskId);
      const before = beforeId === null ? undefined : others.find((x) => x.id === beforeId);
      if (beforeId !== null && !before) throw new Error(`#${beforeId} が見つかりません`);
      if (before) {
        const prev = Math.max(-Infinity, ...others.filter((x) => x.rank < before.rank).map((x) => x.rank));
        t.rank = prev === -Infinity ? before.rank - 1 : (prev + before.rank) / 2;
      } else {
        t.rank = Math.max(0, ...others.map((x) => x.rank)) + 1;
      }
      emit("tasks-changed", structuredClone(state.tasks));
      return structuredClone(t);
    },
    async stopTask(taskId) {
      record("stopTask", taskId);
      const t = state.tasks.find((x) => x.id === taskId);
      if (!t) throw new Error(`#${taskId} が見つかりません`);
      Object.assign(t, {
        status: "blocked",
        statusLine: "手動で停止しました",
        blocker: "手動で停止しました。再開するときはアシスタントに伝えてください",
        activity: "",
      });
      emit("tasks-changed", structuredClone(state.tasks));
      return structuredClone(t);
    },
    async completeTask(taskId) {
      record("completeTask", taskId);
      const t = state.tasks.find((x) => x.id === taskId);
      if (!t) throw new Error(`#${taskId} が見つかりません`);
      Object.assign(t, {
        status: "done",
        statusLine: "手動で完了",
        result: t.result || "手動で完了にしました",
        activity: "",
        needs: null,
        blocker: null,
      });
      emit("tasks-changed", structuredClone(state.tasks));
      return structuredClone(t);
    },
    async openInDesktop(taskId) {
      record("openInDesktop", taskId);
      const t = state.tasks.find((x) => x.id === taskId);
      if (!t) throw new Error(`#${taskId} が見つかりません`);
      Object.assign(t, {
        executor: "desktop",
        status: "needs_you",
        needs: "Claude Desktop で続きを対話",
      });
      emit("tasks-changed", structuredClone(state.tasks));
      return structuredClone(t);
    },
    async saveWorkflow(workflow) {
      record("saveWorkflow", workflow);
      state.workflow = structuredClone(workflow);
      emit("workflow-changed", structuredClone(workflow));
      return structuredClone(workflow);
    },
    async resetWorkflow() {
      record("resetWorkflow");
      state.workflow = structuredClone(state.defaultWorkflow);
      emit("workflow-changed", structuredClone(state.workflow));
      return structuredClone(state.workflow);
    },
    async updateSettings(patch) {
      record("updateSettings", patch);
      Object.assign(state.settings, patch);
      emit("settings-changed", { ...state.settings });
      return { ...state.settings };
    },
    async setMode(m) {
      record("setMode", m);
    },
    async resizeMini(width, height) {
      record("resizeMini", width, height);
    },
    async openUrl(url) {
      record("openUrl", url);
      window.open(url, "_blank");
    },
    async listen(event, handler) {
      const set = (handlers[event] ??= new Set() as never) as Set<typeof handler>;
      set.add(handler);
      return () => set.delete(handler);
    },
    windowMode() {
      if (mode) return mode;
      const p = typeof location !== "undefined" ? new URLSearchParams(location.search).get("mode") : null;
      return p === "mini" ? "mini" : "full";
    },
  };
}
