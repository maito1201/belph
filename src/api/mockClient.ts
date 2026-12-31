// ブラウザ単体（vite dev）とテストで使うモック。デモデータで画面を確認できるようにする。
// 実データは含めない（すべて架空）。

import defaultAutonomy from "../../src-tauri/src/autonomy.txt?raw";
import { approvalPresentation } from "../lib/approval";
import { pausedByProvider, taskResumeWindow } from "../lib/rateLimit";
import { canStartTicket, sameWorkspace } from "../lib/taskWorkspace";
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
  TaskWorkspace,
  TaskDiff,
  DiffSubmission,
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

/** ブラウザーと画面検査で共通の、未着手の書店の修正依頼。 */
export function demoWorkspaceTicket() {
  const ticket = task({ id: 45, title: "返品時の在庫を修正", status: "todo", cwd: "D:/books/shop",
    detail: "返品を受け付けたら、販売できる在庫数に戻す。" });
  const workspace: TaskWorkspace = { state: "available", taskId: ticket.id, updatedAt: ticket.updatedAt,
    source: ticket.cwd!, root: "D:/books/worktrees/ticket-45", branch: "belph/ticket-45",
    base: "main", commit: "a26c7b1f90e641c6bee129e165bebf399047a902" };
  return { ticket, workspace };
}

/** 段階の型から、仕事が踏む並びを作る（架空のデータ用） */
const planOf = (...ids: string[]): PhaseRule[] => ids.map((id) => demoPhaseRules().find((r) => r.phase === id)!);

/** 実行中のチケットの差分のデモ（架空。題材はネット書店の注文 API） */
function demoRunningDiff(taskId: number): TaskDiff {
  return {
    taskId,
    state: "ready",
    message: null,
    repoRoot: "/Users/me/project/example-app",
    live: true,
    truncated: false,
    files: [
      {
        path: "src/orders/refund.ts",
        oldPath: null,
        status: "modified",
        binary: false,
        additions: 3,
        deletions: 1,
        hunks: [
          {
            header: "@@ -17,4 +17,6 @@ export function canRefundOrder(order: Order): boolean {",
            oldStart: 17,
            oldLines: 4,
            newStart: 17,
            newLines: 6,
            lines: [
              { kind: "context", oldLine: 17, newLine: 17, text: '  const paid = order.status === "paid";' },
              { kind: "context", oldLine: 18, newLine: 18, text: "  const withinWindow = elapsedDays(order) <= 30;" },
              { kind: "del", oldLine: 19, newLine: null, text: "  return paid && withinWindow;" },
              { kind: "add", oldLine: null, newLine: 19, text: "  // 発送前の注文は、支払い済みなら期間内でなくても返金できる" },
              { kind: "add", oldLine: null, newLine: 20, text: "  const notShipped = !order.shippedAt;" },
              { kind: "add", oldLine: null, newLine: 21, text: "  return paid && (withinWindow || notShipped);" },
              { kind: "context", oldLine: 20, newLine: 22, text: "}" },
            ],
          },
        ],
      },
      {
        path: "tests/orders/refund.test.ts",
        oldPath: null,
        status: "added",
        binary: false,
        additions: 4,
        deletions: 0,
        hunks: [
          {
            header: "@@ -0,0 +1,4 @@",
            oldStart: 0,
            oldLines: 0,
            newStart: 1,
            newLines: 4,
            lines: [
              { kind: "add", oldLine: null, newLine: 1, text: 'import { canRefundOrder } from "../../src/orders/refund";' },
              { kind: "add", oldLine: null, newLine: 2, text: 'test("発送前なら期間外でも返金できる", () => {' },
              { kind: "add", oldLine: null, newLine: 3, text: '  expect(canRefundOrder({ status: "paid", shippedAt: null, createdAt: "2026-01-01" })).toBe(true);' },
              { kind: "add", oldLine: null, newLine: 4, text: "});" },
            ],
          },
        ],
      },
      {
        path: "docs/orders/refund.md",
        oldPath: "docs/orders/cancel.md",
        status: "renamed",
        binary: false,
        additions: 0,
        deletions: 0,
        hunks: [],
      },
      {
        path: "assets/refund-flow.png",
        oldPath: null,
        status: "modified",
        binary: true,
        additions: 0,
        deletions: 0,
        hunks: [],
      },
    ],
    additions: 7,
    deletions: 1,
    capturedAt: iso(35),
    updatedAt: iso(2),
  };
}

/** 終了して保存した差分のデモ（架空） */
function demoStoredDiff(taskId: number): TaskDiff {
  return {
    taskId,
    state: "ready",
    message: null,
    repoRoot: "/Users/me/project/example-app",
    live: false,
    truncated: false,
    files: [
      {
        path: "package.json",
        oldPath: null,
        status: "modified",
        binary: false,
        additions: 2,
        deletions: 2,
        hunks: [
          {
            header: "@@ -10,4 +10,4 @@",
            oldStart: 10,
            oldLines: 4,
            newStart: 10,
            newLines: 4,
            lines: [
              { kind: "context", oldLine: 10, newLine: 10, text: '  "dependencies": {' },
              { kind: "del", oldLine: 11, newLine: null, text: '    "date-fns": "^3.6.0",' },
              { kind: "add", oldLine: null, newLine: 11, text: '    "date-fns": "^4.1.0",' },
              { kind: "del", oldLine: 12, newLine: null, text: '    "zod": "^3.23.8",' },
              { kind: "add", oldLine: null, newLine: 12, text: '    "zod": "^3.24.0",' },
              { kind: "context", oldLine: 13, newLine: 13, text: '    "react": "^19.1.0"' },
            ],
          },
        ],
      },
    ],
    additions: 2,
    deletions: 2,
    capturedAt: iso(40),
    updatedAt: iso(20),
  };
}

/** デモ用の、チケットごとの変更したコード */
export function demoTaskDiffFor(task: Task): TaskDiff {
  if (task.id === 12) {
    const live = task.status === "running";
    return { ...demoRunningDiff(task.id), live, reviewVersion: live ? "12".repeat(32) : null };
  }
  if (task.id === 9) return demoStoredDiff(task.id);
  const base: TaskDiff = {
    taskId: task.id,
    state: "empty",
    message: null,
    repoRoot: null,
    live: task.status === "running",
    truncated: false,
    files: [],
    additions: 0,
    deletions: 0,
    capturedAt: null,
    updatedAt: null,
  };
  if (task.status === "todo") {
    return { ...base, message: "まだ着手していません。着手すると、この仕事で変更したファイルを確認できます。" };
  }
  if (task.status === "running") return { ...base, message: "まだ変更はありません。" };
  if (task.status === "needs_you" || task.status === "blocked") return { ...base, message: "変更されたファイルはありません。" };
  return {
    ...base,
    state: "unavailable",
    message: "この仕事の変更の記録がありません（変更の記録を始める前に実行された仕事です）。",
  };
}

// 表示後に変化した差分や他の仕事の行を、まとめて送る指示の一部にしない。
function matchesReview(taskId: number, diff: TaskDiff, review: DiffSubmission): boolean {
  if (diff.taskId !== taskId || diff.state !== "ready" || !diff.live || diff.sharedWorktree || diff.truncated ||
      !diff.capturedAt || !diff.repoRoot || review.version?.length !== 64 || review.version !== diff.reviewVersion ||
      !review.lines.length || review.lines.length > 4000) return false;
  const requested = new Set<string>();
  for (const { path, oldPath, kind, line } of review.lines) {
    if (!Number.isInteger(line) || line <= 0) return false;
    requested.add(JSON.stringify([path, oldPath, kind, line]));
  }
  if (requested.size !== review.lines.length) return false;
  for (const file of diff.files) {
    if (file.binary) continue;
    for (const hunk of file.hunks) {
      for (const { kind, newLine, oldLine } of hunk.lines) {
        if (kind !== "add" && kind !== "del") continue;
        requested.delete(JSON.stringify([file.path, file.oldPath, kind, kind === "add" ? newLine : oldLine]));
      }
    }
  }
  return requested.size === 0;
}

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
      { taskId: 31, prUrl: "https://github.com/example/api/pull/120", head: "4f2a9c1", checkId: 1, rounds: 0, fixTaskId: null, summary: "api と web・app の呼び出し元を確認した" },
      { taskId: 32, prUrl: "https://github.com/example/api/pull/118", head: "77d0e2a", checkId: 2, rounds: 2, fixTaskId: 41, summary: "api と web の呼び出し元を確認した" },
      { taskId: 35, prUrl: "https://github.com/example/api/pull/110", head: "1b7e3f0", checkId: 3, rounds: 3, fixTaskId: null, summary: "3回目の確認。システム全体の指摘が直っていない" },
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
      activeRun: 12,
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
      brief: {
        reportedAt: iso(5),
        evidence: "小規模な更新では注文のテストが全件通過。メジャー更新では返品のテストが2件失敗しました。",
        nextStep: "対象を確定し、更新後に注文と返品のテストを再実行します。",
        choices: [
          { label: "今回は小規模な更新のみ", consequence: "既存の挙動を保てます。メジャー更新は別途対応します。", recommended: true },
          { label: "メジャー更新も含める", consequence: "返品処理の変更と追加テストが必要です。", recommended: false },
        ],
      },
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
      detail: "入荷通知を受け取る方法を確認して、質問のスレッドに回答する。",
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
      autonomy: defaultAutonomy.trimEnd().replace(/\r\n/g, "\n"),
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
  /** 実際のディスクに触れず、チケットごとに Git の確認結果を切り替える。 */
  workspaces: Map<number, TaskWorkspace>;
  /** テスト用: イベントを流す */
  emit<E extends EventName>(event: E, payload: BackendEvents[E]): void;
  /** テスト用: 新しい依頼を受け、許可範囲内なら判断を求めずに処理する */
  requestApproval(approval: Approval): void;
  acceptInstruction(taskId: number, instruction: number | string, confirmation?: "unknown"): void;
  reportProgress(taskId: number, statusLine: string): void;
  reportResult(taskId: number, result: string, brief: Task["brief"], file?: "same" | "changed", firstDifference?: number,
    citation?: Pick<NonNullable<Task["completedFeedback"]>, "basis" | "unresolvedRead">): void;
  /** 架空のパスの解決先。未指定ならパス自身、null はファイルを確認できない状態 */
  readTargets: Map<string, string | null>;
  /** テスト用: 呼ばれた操作の記録 */
  calls: { method: string; args: unknown[] }[];
  /** テスト用: getChecks が返す受け入れ要件の結果（書き換えると次の読み直しから変わる） */
  checks: ChecksView;
  /** テスト用: getAutomationRuns が返す実行の記録 */
  runs: AutomationRun[];
}

export function createMockClient(initial: Snapshot = demoSnapshot(), mode?: Mode): MockClient {
  const state: Snapshot = structuredClone(initial);
  const workspaces = new Map<number, TaskWorkspace>();
  const taskEvents: (TaskEvent & { deliverySeen?: boolean })[] = [];
  const resumeEvents: { taskId: number; kind: "manual" | "schedule" | "cancel" }[] = [];
  const reservedLimits = new Map<number, number>();
  const pathHistory: { taskId: number; path: string; allowed: number; denied: number; initial: number }[] = [];
  const previousDecisions = (taskId: number, path: string) => pathHistory.find(h => h.taskId === taskId && h.path === path);
  for (const approval of state.approvals) {
    const { taskId } = approval;
    const { target, prior } = approvalPresentation(approval);
    if (taskId !== null && prior && !previousDecisions(taskId, target)) {
      pathHistory.push({ taskId, path: target, ...prior, initial: prior.allowed + prior.denied });
    }
  }
  const readTargets = new Map<string, string | null>();
  const grantedTargets = new Map<string, string>();
  const previousReads = new Map<number, number>();
  for (const task of state.tasks) {
    if (!task.readGrants) continue;
    previousReads.set(task.id, task.readGrants.reduce((n, g) => n + g.uses, 0));
    for (const grant of task.readGrants) grantedTargets.set(grant.id, grant.path);
  }
  let nextGrant = 0;
  let requestedTicket: number | null = null;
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
  const approvalEvent = (taskId: number, kind: "approval" | "repeat_read" | "revoke_read", text: string, approval?: Approval) => {
    taskEvents.push({ id: taskEvents.length + 4, taskId, at: now(), kind, text,
      ...(approval && { approvalDecision:true, approval:structuredClone(approval) }) });
  };
  const comparisons = new Map<number, {path: string; grant?: string}>();
  const resolveRead = (path: string) => readTargets.has(path) ? readTargets.get(path) : path;
  const isRunning = (task: Task) => task.status === "running" && task.executor === "background";
  const stoppedAtLimit = (task: Task) => task.status === "needs_you" && task.executor === "background"
    && task.source !== "pr_gate" && !task.brief?.choices.length && pausedByProvider(task.needs ?? "");
  const clearResume = (task: Task) => {
    reservedLimits.delete(task.id);
    delete task.resumeLimitAt;
    delete task.resumeLimitAtUnknown;
    delete task.resumeOnceAt;
    delete task.canScheduleResume;
  };
  const expireRun = (task: Task) => {
    clearResume(task);
    delete task.activeRun;
    delete task.sentFeedbackId;
    delete task.previousFeedbackId;
    delete task.completedFeedback;
    delete task.readGrants;
    if (state.approvals.some(a => a.taskId === task.id)) {
      state.approvals = state.approvals.filter(a => a.taskId !== task.id);
      emit("approvals-changed", structuredClone(state.approvals));
    }
  };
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
      reply: "本番データの操作は人に任せる方針にしました。ほかに変更はありますか？",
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
    readTargets,
    workspaces,
    requestApproval(request) {
      if (request.status !== "pending") throw new Error("この承認はすでに処理済みです");
      const approval = structuredClone(request);
      const task = state.tasks.find(t => t.id === approval.taskId);
      const { repeatFile, isFile, target } = approvalPresentation(approval);
      if (repeatFile && (!task || !isRunning(task))) throw new Error("依頼した実行役は終了しました");
      const grant = task?.readGrants?.find(g => g.path === repeatFile);
      if (task && grant) {
        const resolved = resolveRead(grant.path);
        if (resolved && grantedTargets.get(grant.id) === resolved) {
          grant.uses++;
          approvalEvent(task.id, "repeat_read", `許可範囲内の再読み込み · ${grant.path}`);
          emit("tasks-changed", structuredClone(state.tasks));
          return;
        }
        task.readGrants = task.readGrants?.filter(g => g.id !== grant.id);
        emit("tasks-changed", structuredClone(state.tasks));
      }
      if (task && isFile) {
        const prior = previousDecisions(task.id, target);
        if (prior) {
          const input = approval.input as { belphApproval?: { prior?: { allowed: number; denied: number } } };
          (input.belphApproval ??= {}).prior = { allowed: prior.allowed, denied: prior.denied };
        }
      }
      if (task) clearResume(task);
      state.approvals.push(approval);
      emit("approvals-changed", structuredClone(state.approvals));
      if (task) emit("tasks-changed", structuredClone(state.tasks));
    },
    async getSnapshot() {
      return structuredClone(state);
    },
    async checkPstack() {
      return { version: "0.15.50", worker: true, playbooks: [
        { name: "playbook-feature", when: "機能追加の設計・実装・動作確認" },
        { name: "playbook-session-pickup", when: "中断した仕事の状況を復元して再開" },
      ], guides: [
        { name: "ketchup", when: "前回からの変更と判断事項を要約する" },
        { name: "why", when: "判断の根拠を確認する" },
        { name: "blast-radius", when: "変更の影響範囲を確認する" },
      ] };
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
    async scheduleResumeOnce(taskId, updatedAt, resetAt, replaceAt) {
      if (replaceAt != null) record("scheduleResumeOnce", taskId, updatedAt, resetAt, replaceAt);
      else if (resetAt == null) record("scheduleResumeOnce", taskId, updatedAt);
      else record("scheduleResumeOnce", taskId, updatedAt, resetAt);
      const task = state.tasks.find(t => t.id === taskId);
      if (!task || task.updatedAt !== updatedAt) throw new Error("仕事が更新されました。停止理由を確認してください");
      if (replaceAt == null && task.resumeOnceAt) throw new Error("再開はすでに予約済みです");
      const wait = state.engine.resumeWaits?.[taskId];
      const saved = replaceAt && wait?.at === replaceAt && wait.cause === "limit" ? wait.resetAt : undefined;
      const expected = replaceAt == null ? taskResumeWindow(state.engine, task) : state.engine.resumeAtLimit ?? saved;
      if (state.engine.resumeAtLimitUnknown || expected === "unknown")
        throw new Error("利用枠の更新時刻が不明なため、予約できません");
      if (resetAt !== expected || (resetAt != null && resetAt * 1000 <= Date.now()))
        throw new Error("利用枠の状況が変わりました。再開時刻を確認してください");
      if (replaceAt != null) {
        if (!state.settings.onboardingDone || task.resumeOnceAt !== replaceAt || resetAt == null ||
            Date.parse(replaceAt) + 3600000 > resetAt * 1000 || Date.parse(replaceAt) + 3600000 <= Date.now())
          throw new Error("予約が変更されたか、すでに再開しています");
      }
      if ((!task.canScheduleResume && replaceAt == null) || !stoppedAtLimit(task) || !task.sessionId || task.queued || task.retryAt ||
          task.activeRun != null || task.instructionQueue?.length || task.missedInstructions?.length ||
          task.uncertainInstructions?.length || state.approvals.some(a => a.taskId === taskId && a.status === "pending")) {
        throw new Error("この仕事は予約できません。停止理由と未確認の指示を確認してください");
      }
      resumeEvents.push({ taskId, kind: "schedule" });
      if (resetAt != null && resetAt === task.resumeLimitAt && state.engine.rateLimitUtilization == null)
        reservedLimits.set(task.id, resetAt);
      delete task.resumeLimitAt;
      delete task.resumeLimitAtUnknown;
      task.resumeOnceAt = new Date(resetAt == null ? Date.now() + 15 * 60_000 : resetAt * 1000).toISOString();
      delete task.canScheduleResume;
      emit("tasks-changed", structuredClone(state.tasks));
    },
    async scheduleResumesOnce(items, resetAt) {
      record("scheduleResumesOnce", items, resetAt);
      if (!items.length || state.settings.autopilot || !state.settings.onboardingDone ||
          state.engine.resumeAtLimitUnknown || state.engine.resumeAtLimit !== resetAt || resetAt * 1000 <= Date.now())
        throw new Error("利用枠か実行条件が変わりました。時刻と対象を確認してください");
      const seen = new Set<string>();
      const tasks = items.map(({taskId,updatedAt}) => {
        const t = state.tasks.find(task => task.id === taskId);
        if (!t?.canScheduleResumesOnce || !t.canScheduleResume || !stoppedAtLimit(t) || t.resumeOnceAt ||
            t.updatedAt !== updatedAt || !t.sessionId || seen.has(t.sessionId) || t.queued || t.retryAt ||
            t.interruptedOnce || t.unreadReplies || t.awaitingReplies || t.instructionQueue?.length ||
            t.activeRun != null || t.activeOperations?.length || t.watch || t.brief?.choices.length ||
            state.tasks.some(other => other.id !== t.id && other.sessionId === t.sessionId) ||
            t.missedInstructions?.length || t.uncertainInstructions?.length ||
            (t.latestDecision && !t.latestDecision.receivedAt) ||
            state.approvals.some(a => a.taskId === taskId && a.status === "pending"))
          throw new Error("#" + taskId + " の状態が変わりました。対象を確認してください");
        seen.add(t.sessionId);
        return t;
      });
      for (const t of tasks) {
        t.resumeOnceAt = new Date(resetAt * 1000).toISOString();
        delete t.resumeLimitAt;
        delete t.resumeLimitAtUnknown;
        delete t.canScheduleResume;
        resumeEvents.push({taskId:t.id,kind:"schedule"});
      }
      emit("tasks-changed", structuredClone(state.tasks));
    },
    async cancelResumeOnce(taskId, at) {
      record("cancelResumeOnce", taskId, at);
      const task = state.tasks.find(t => t.id === taskId);
      if (!task?.resumeOnceAt || task.resumeOnceAt !== at) {
        emit("tasks-changed", structuredClone(state.tasks));
        throw new Error("予約が変更されたか、すでに再開しています");
      }
      resumeEvents.push({ taskId, kind: "cancel" });
      delete task.resumeOnceAt;
      task.canScheduleResume = stoppedAtLimit(task);
      const saved = reservedLimits.get(task.id);
      if (saved && saved * 1000 > Date.now() && task.canScheduleResume) task.resumeLimitAt = saved;
      reservedLimits.delete(task.id);
      emit("tasks-changed", structuredClone(state.tasks));
    },
    async decideApproval(id, allow, message, repeatRead, compareReadId) {
      if (compareReadId) record("decideApproval", id, allow, message, false, compareReadId);
      else if (repeatRead) record("decideApproval", id, allow, message, true);
      else record("decideApproval", id, allow, message);
      const approval = state.approvals.find(a => a.id === id && a.status === "pending");
      if (!approval) throw new Error("この承認はすでに処理済みです");
      const task = state.tasks.find(t => t.id === approval.taskId);
      const { repeatFile, isFile, target } = approvalPresentation(approval);
      if (repeatRead && (!allow || !repeatFile)) throw new Error("この操作では再読み込みを許可できません");
      state.approvals = state.approvals.filter((a) => a.id !== id);
      if (repeatFile && (!task || !isRunning(task))) {
        emit("approvals-changed", structuredClone(state.approvals));
        throw new Error("依頼した実行役は終了しました。この承認は期限切れです");
      }
      if (task) {
        if (repeatFile) {
          const grants = (task.readGrants ?? []).filter(g => g.path !== repeatFile);
          const resolved = resolveRead(repeatFile);
          if (repeatRead && resolved) {
            let grantId: string;
            do { grantId = `mock-read-${++nextGrant}`; } while (grantedTargets.has(grantId));
            grantedTargets.set(grantId, resolved);
            grants.push({ id: grantId, path: repeatFile, uses: 0 });
            grants.sort((a, b) => a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
          }
          task.readGrants = grants;
        }
        if (isFile) {
          const history = previousDecisions(task.id, target);
          if (history) history[allow ? "allowed" : "denied"]++;
          else pathHistory.push({ taskId: task.id, path: target, allowed: allow ? 1 : 0, denied: allow ? 0 : 1, initial: 0 });
        }
        approvalEvent(task.id, "approval", repeatRead ? "許可 · 今回の実行中は同じファイルの再読み込みも許可"
          : allow ? "許可" : message?.trim() ? "却下: " + message.trim() : "却下",
          { ...approval, status: allow ? "allowed" : "denied", decidedAt: now() });
        // RPC の却下応答と指示は別に届く。実行役が受け取るまで送信待ちのままにする。
        const source = (approval.input as { belphApproval?: { source?: string } } | null)?.belphApproval?.source;
        if (!allow && message?.trim() && (source === "opencode" || source === "codex")) {
          delete task.sentFeedbackId;
          delete task.previousFeedbackId;
          const id = taskEvents.length + 4;
          const at = now();
          const info = approvalPresentation(approval, task);
          if (info.editTarget) comparisons.set(id, {
            path: info.editTarget, grant: compareReadId && info.compareReadId === compareReadId &&
              grantedTargets.get(compareReadId) === resolveRead(info.editTarget) ? compareReadId : undefined,
          });
          taskEvents.push({ id, taskId: task.id, at, kind: "pending_instruction", isApprovalFeedback: true, text: message.trim() });
          (task.instructionQueue ??= []).push({ id, kind: "pending_instruction" });
          task.updatedAt = at;
        }
        emit("tasks-changed", structuredClone(state.tasks));
      }
      emit("approvals-changed", structuredClone(state.approvals));
    },
    async revokeRead(taskId, grantId) {
      record("revokeRead", taskId, grantId);
      const task = state.tasks.find((t) => t.id === taskId);
      const grant = task?.readGrants?.find(g => g.id === grantId);
      if (!task || !grant) {
        emit("tasks-changed", structuredClone(state.tasks));
        throw new Error("この許可はすでに解除されたか、実行が切り替わりました");
      }
      task.readGrants = task.readGrants?.filter(g => g.id !== grantId);
      approvalEvent(task.id, "revoke_read", `再読み込みの許可を解除 · ${grant.path}`);
      emit("tasks-changed", structuredClone(state.tasks));
    },
    async getTaskEffort() {
      record("getTaskEffort");
      return state.tasks.filter((t) => t.executor !== "human").map((t) => {
        // 本人の判断として数えた却下理由は、別の介入として二重に数えない。
        const sent = taskEvents.filter((i) => i.taskId === t.id && !i.isApprovalFeedback);
        const paths = pathHistory.filter(h => h.taskId === t.id);
        // store::question_key_sql と同じく、質問の末尾の疑問符・感嘆符の違いは再回答として扱う。
        const questions = sent.flatMap(i => {
          const text = i.answeredQuestion?.trim();
          return text ? [text.replace(/[\s!?！？]+$/u, "") || text] : [];
        });
        return {
          taskId: t.id, replies: sent.filter(i => ["instruction", "steering_instruction", "uncertain_instruction"].includes(i.kind)
            || (i.kind === "note" && i.text.startsWith("自分:"))).length,
          answerContinuations: 0, checkRecoveries: 0, operationIncidents: 0, operationReconciliations: 0, assistedSinceIssue: false,
          repeatedQuestions: questions.length - new Set(questions).size,
          unsent: sent.filter((i) => ["pending_instruction", "missed_instruction", "retry_instruction"].includes(i.kind)).length,
          manual: calls.filter((c) => ["stopTask", "completeTask"].includes(c.method) && c.args[0] === t.id).length,
          decisions: paths.reduce((n, h) => n + h.initial, 0) + sent.filter(e => e.kind === "approval").length,
          repeatedPaths: paths.reduce((n, h) => n + h.allowed + h.denied - 1, 0),
          repeatReads: (previousReads.get(t.id) ?? 0) + sent.filter(e => e.kind === "repeat_read").length,
          revokedReads: sent.filter(e => e.kind === "revoke_read").length,
          manualResumes: resumeEvents.filter(e => e.taskId === t.id && e.kind === "manual").length,
          resumeSchedules: resumeEvents.filter(e => e.taskId === t.id && e.kind === "schedule").length,
          resumeCancellations: resumeEvents.filter(e => e.taskId === t.id && e.kind === "cancel").length,
          handoffs: 0, retries: 0, resumes: 0, resultAt: t.status === "done" && t.result ? t.updatedAt : null,
        };
      });
    },
    async getTaskEvents(taskId): Promise<TaskEvent[]> {
      record("getTaskEvents", taskId);
      const task = state.tasks.find(t => t.id === taskId);
      return [
        {
          id: 1,
          taskId,
          at: iso(60),
          kind: "created",
          text: task?.source === "github" ? "GitHub から収集" : "チケットを作成",
        },
        ...(task?.status === "todo" ? [] : [
          { id: 2, taskId, at: iso(50), kind: "status", text: "着手" },
          {
            id: 3,
            taskId,
            at: iso(10),
            kind: "progress",
            text: taskId === 13 ? "注文データの取得が完了" : task?.statusLine || "作業に着手",
          },
        ]),
        ...structuredClone(taskEvents.filter((e) => e.taskId === taskId)),
      ];
    },
    async getTaskWorkspace(taskId) {
      record("getTaskWorkspace", taskId);
      const item = workspaces.get(taskId);
      const t = state.tasks.find(t => t.id === taskId);
      if (!t || !item || (item.state === "available" && !canStartTicket(t))) return null;
      return { ...item, updatedAt:t.updatedAt };
    },
    async startTicket(taskId, updatedAt, message, workspace) {
      record("startTicket", taskId, updatedAt, message, workspace);
      const t = state.tasks.find(t => t.id === taskId);
      if (!t || t.updatedAt !== updatedAt || !canStartTicket(t) || state.approvals.some(a => a.taskId === taskId && a.status === "pending"))
        throw new Error("着手条件が変わりました。最新の内容を確認してください。");
      const item = workspaces.get(taskId);
      if (workspace && (!item || item.state !== "available" || !sameWorkspace(workspace, { ...item, updatedAt })))
        throw new Error("作業場所の候補が変わりました。もう一度確認してください。");
      if (item?.state === "missing") throw new Error("専用の作業場所を確認できません。");
      const at = now();
      if (workspace) {
        workspaces.set(taskId, { ...workspace, state:"ready", updatedAt:at });
      }
      if (message.trim()) taskEvents.push({ id:taskEvents.length + 4, taskId, at, text:"自分: " + message, kind:"note" });
      Object.assign(t, { status:"running", sessionId:"codex:books-" + taskId, queued:false, updatedAt:at, statusLine:"作業を開始しました" });
      emit("tasks-changed", structuredClone(state.tasks));
    },
    async getTaskDiff(taskId): Promise<TaskDiff> {
      record("getTaskDiff", taskId);
      const t = state.tasks.find((x) => x.id === taskId);
      if (!t) throw new Error(`タスク #${taskId} が見つかりません`);
      return structuredClone(demoTaskDiffFor(t));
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
      if (t.status === "needs_you" && t.needs?.startsWith("踏む段階が決まっていません: ")) {
        clearResume(t);
        t.status = "todo";
        t.needs = null;
      }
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
    async acknowledgeDeliveryIssue(taskId, eventId) {
      record("acknowledgeDeliveryIssue", taskId, eventId);
      const task = state.tasks.find(t => t.id === taskId);
      if (!task) return;
      const event = taskEvents.find(e => e.taskId === taskId && e.id === eventId);
      if (event) event.deliverySeen = true;
      task.missedInstructions = task.missedInstructions?.filter(id => id !== eventId);
      task.uncertainInstructions = task.uncertainInstructions?.filter(id => id !== eventId);
      emit("tasks-changed", structuredClone(state.tasks));
    },
    async acknowledgeFileDifference(taskId, instructionId) {
      record("acknowledgeFileDifference", taskId, instructionId);
      const task = state.tasks.find(t => t.id === taskId);
      const proof = task?.completedFeedback;
      if (!proof?.fileName || proof.id !== instructionId || task?.status !== "done" || (proof.comparison !== "changed" && !proof.unresolvedRead))
        throw new Error("確認対象のファイルが変わりました");
      proof.reviewed = true;
      emit("tasks-changed", structuredClone(state.tasks));
    },
    async acknowledgeChanges(changeIds, checkIds = []) {
      if (checkIds.length) record("acknowledgeChanges", changeIds, checkIds);
      else record("acknowledgeChanges", changeIds);
      for (const task of state.tasks) {
        if (task.checkDigest && checkIds.includes(task.checkDigest.through)) delete task.checkDigest;
        if (task.statusDigest && changeIds.includes(task.statusDigest.through)) delete task.statusDigest;
      }
      emit("tasks-changed", structuredClone(state.tasks));
    },
    async readReplies(taskId, through) {
      record("readReplies", taskId, through);
      const task = state.tasks.find((item) => item.id === taskId);
      if (task?.unreadReplies?.lastId === through) {
        delete task.unreadReplies;
        emit("tasks-changed", structuredClone(state.tasks));
      }
    },
    async editInstruction(taskId, eventId, revision, kind, text) {
      record("editInstruction", taskId, eventId, revision, kind, text);
      const event = taskEvents.find(e => e.id === eventId && e.taskId === taskId);
      const task = state.tasks.find(t => t.id === taskId);
      const entry = task?.instructionQueue?.find(i => i.id === eventId);
      if (!task || !entry || !event || event.revision !== revision || event.kind !== kind ||
          !["pending_instruction","retry_instruction"].includes(kind)) throw new Error("送信状況が変わりました");
      event.text = text.trim();
      if (event.requestedGuide && !text.includes(`pstack の ${event.requestedGuide} を参照して、`)) delete event.requestedGuide;
      entry.revision = event.revision = revision + 1;
      clearResume(task);
      task.updatedAt = new Date().toISOString();
      emit("tasks-changed", structuredClone(state.tasks));
    },
    async withdrawInstruction(taskId, eventId, revision = 0) {
      record("withdrawInstruction", taskId, eventId, ...(revision ? [revision] : []));
      const event = taskEvents.find((e) => e.id === eventId && e.taskId === taskId);
      if ((event?.revision ?? 0) !== revision || (event?.kind !== "pending_instruction" && event?.kind !== "retry_instruction")) throw new Error("送信済みの指示は取り消せません");
      event.kind = "withdrawn_instruction";
      const task = state.tasks.find(t => t.id === taskId);
      if (task) {
        task.instructionQueue = task.instructionQueue?.filter(item => item.id !== eventId);
        clearResume(task);
        task.updatedAt = new Date().toISOString();
        emit("tasks-changed", structuredClone(state.tasks));
      }
    },
    async messageTask(taskId, message, target, decision, guide, review) {
      record("messageTask", taskId, message, target.status, ...(guide ? [guide] : []));
      const t = state.tasks.find((x) => x.id === taskId);
      if (review) {
        message = message.trim();
        if (!message || Array.from(message).length > 4000) throw new Error("指示は1〜4000文字で入力してください");
        const checkRecipient = () => {
          if (state.approvals.some(a => a.taskId === taskId && a.status === "pending"))
            throw new Error("承認待ちのため送信していません。判断後に差分を再読み込みしてください");
          if (!t || !isRunning(t) || t.activeRun == null || t.activeRun !== target.activeRun ||
              t.status !== target.status || t.executor !== target.executor || t.sessionId !== target.sessionId)
            throw new Error("実行役が切り替わったため送信していません。最新の状態を確認してください");
          if (t.source === "pr_gate" || t.blocker?.startsWith("レビュー待ち: "))
            throw new Error("現在の状態では実行役に指示できません");
        };
        checkRecipient();
        if (!matchesReview(taskId, await this.getTaskDiff(taskId), review))
          throw new Error("差分が変わったため送信していません。差分を再読み込みし、対象行を確認してください");
        checkRecipient();
      }
      if (t && t.status !== "running" && workspaces.get(taskId)?.state === "missing")
        throw new Error("専用の作業場所を確認できません。");
      if (!t || t.status !== target.status || t.executor !== target.executor || t.sessionId !== target.sessionId ||
        (t.status === "running" && t.activeRun !== target.activeRun) ||
        (t.status === "blocked" && t.blocker !== target.blocker)) throw new Error("指示先または状態が変わりました");
      if (t.status === "needs_you" && decision !== (t.brief?.reportedAt ?? t.needs)) throw new Error("質問が変わりました");
      const { restoredFrom, quotedReplyId } = target;
      const unread = t.unreadReplies;
      const replies = unread && quotedReplyId != null ? await this.getTaskEvents(taskId) : [];
      if (restoredFrom != null) {
        const source = taskEvents.find(e => e.taskId === taskId && e.id === restoredFrom && e.kind === "missed_instruction");
        if (!t.missedInstructions?.includes(restoredFrom) || source?.isApprovalFeedback)
          throw new Error("元の指示はすでに確認済みか、再送できません");
        if (source) source.deliverySeen = true;
        t.missedInstructions = t.missedInstructions.filter(id => id !== restoredFrom);
      }
      if (unread && quotedReplyId != null) {
        const ids = unread.ids ?? replies.filter(e => e.taskId === taskId && e.kind === "worker_reply"
          && e.id >= unread.firstId && e.id <= unread.lastId).map(e => e.id).sort((a,b) => a-b);
        if (ids.includes(quotedReplyId) && ids.length === unread.count) {
          const rest = ids.filter(id => id !== quotedReplyId);
          const lastId = rest[rest.length - 1];
          if (!rest.length) delete t.unreadReplies;
          else t.unreadReplies = { ids:rest, firstId:rest[0], lastId, count:rest.length,
            preview:Array.from(replies.find(e => e.id === lastId)?.text ?? "").slice(0,101).join("") };
        }
      }
      const pending = t.status === "running" && t.executor === "background";
      const at = new Date().toISOString();
      const paused = stoppedAtLimit(t) || !!t.interruptedOnce;
      if (!pending) delete t.interruptedOnce;
      const question = t.status === "needs_you" && t.executor === "background" && !paused && t.needs?.trim();
      if (question) t.lastAnsweredAt = at;
      if (paused && message === "続きから再開") resumeEvents.push({ taskId, kind: "manual" });
      if (!paused || message !== "続きから再開") taskEvents.push(question || (!pending && restoredFrom != null)
        ? { id: taskEvents.length + 4, taskId, at, text: "自分: " + message, kind: "note", answeredQuestion: question || undefined }
        : { id: taskEvents.length + 4, taskId, at, text: message, requestedGuide: guide, revision: pending ? 0 : undefined, kind: pending ? "pending_instruction" : "instruction" });
      delete t.sentFeedbackId;
      delete t.previousFeedbackId;
      if (pending) (t.instructionQueue ??= []).push({ id: taskEvents[taskEvents.length - 1].id, kind: "pending_instruction" });
      if (!pending) expireRun(t);
      if (!pending) Object.assign(t, { brief: null, statusLine: paused ? "作業を再開しました" : "指示を受けて再開", needs: null, blocker: null, queued: false, watch: null, retryAt: null });
      Object.assign(t, { updatedAt: at, status: "running" });
      emit("tasks-changed", structuredClone(state.tasks));
    },
    acceptInstruction(taskId, instruction, confirmation) {
      const t = state.tasks.find(t => t.id === taskId);
      const matches = taskEvents.filter(e => e.taskId === taskId && e.kind === "pending_instruction" &&
        (typeof instruction === "number" ? e.id === instruction : !e.isApprovalFeedback && e.text === instruction));
      const [item] = matches;
      if (matches.length !== 1 || t?.status !== "running" || !t.instructionQueue?.some(q => q.id === item.id)) return;
      item.kind = "instruction";
      if (item.isApprovalFeedback && confirmation !== "unknown") {
        item.feedbackSent = true;
        if (!taskEvents.some(e => e.taskId === taskId && e.id > item.id && e.kind.endsWith("instruction"))) t.sentFeedbackId = item.id;
      }
      t.instructionQueue = t.instructionQueue?.filter(q => q.id !== item.id);
      t.updatedAt = now();
      emit("tasks-changed", structuredClone(state.tasks));
    },
    reportProgress(taskId, statusLine) {
      const task = state.tasks.find(t => t.id === taskId);
      if (task?.status !== "running" || !statusLine.trim()) return;
      const at = now();
      if (task.sentFeedbackId != null) task.previousFeedbackId = task.sentFeedbackId;
      delete task.sentFeedbackId;
      Object.assign(task, { updatedAt: at, statusLine });
      taskEvents.push({ id: taskEvents.length + 4, at, taskId, kind: "progress", text: statusLine });
      emit("tasks-changed", structuredClone(state.tasks));
    },
    reportResult(taskId, result, brief, file, firstDifference, citation) {
      const task = state.tasks.find(t => t.id === taskId);
      if (task?.status !== "running" || task.instructionQueue?.length || state.approvals.some(a => a.taskId === taskId)) return;
      const id = task.sentFeedbackId ?? task.previousFeedbackId;
      const sample = id && comparisons.get(id);
      const verified = sample && sample.grant && task.readGrants?.some(g => g.id === sample.grant && g.path === sample.path)
        && grantedTargets.get(sample.grant) === resolveRead(sample.path);
      const at = now();
      expireRun(task);
      if (id && taskEvents.some(e => e.taskId === taskId && e.id === id && e.feedbackSent)) {
        task.completedFeedback = { id, fileName: sample ? sample.path.split(/[\\/]/).pop() : undefined,
          ...(verified && file ? citation : undefined),
          comparison: verified && file ? file : "unknown",
          firstDifference: verified && file === "changed" ? firstDifference : undefined };
      }
      Object.assign(task, { updatedAt: at, status: "done", statusLine: result, result, brief, activity: "" });
      const decisions = taskEvents.filter(e => e.taskId === taskId && e.kind === "approval").reverse();
      task.statusChanges = [{ previous:"running", current:"done", at, reason:result },
        ...decisions.flatMap(e => [
          { previous:"needs_you", current:"running", at:e.at, reason:e.text },
          { previous:"running", current:"needs_you", at:e.at, reason:"承認待ち" },
        ] satisfies NonNullable<Task["statusChanges"]>)];
      task.statusDigest = { previous:"running", through:taskEvents.length + 4, count:task.statusChanges.length };
      taskEvents.push({ id: taskEvents.length + 4, at, taskId, kind: "result", text: result });
      emit("tasks-changed", structuredClone(state.tasks));
    },
    async stopTask(taskId) {
      record("stopTask", taskId);
      for (const event of taskEvents) {
        if (event.taskId === taskId && event.kind === "pending_instruction") event.kind = "missed_instruction";
      }
      const t = state.tasks.find((x) => x.id === taskId);
      if (!t) throw new Error(`#${taskId} が見つかりません`);
      expireRun(t);
      Object.assign(t, {
        status: "blocked", instructionQueue: [],
        missedInstructions: [...new Set([...(t.missedInstructions ?? []), ...taskEvents
          .filter(e => e.taskId === taskId && e.kind === "missed_instruction" && !e.deliverySeen).map(e => e.id)])],
        updatedAt: new Date().toISOString(), queued: false, watch: null, retryAt: null,
        brief: null,
        statusLine: "手動で停止しました",
        blocker: "手動で停止しました。再開するときはアシスタントに伝えてください",
        activity: "",
      });
      emit("tasks-changed", structuredClone(state.tasks));
      return structuredClone(t);
    },
    async completeTask(taskId, expectedReview) {
      record("completeTask", taskId, ...(expectedReview ? [expectedReview] : []));
      const t = state.tasks.find((x) => x.id === taskId);
      if (!t) throw new Error(`#${taskId} が見つかりません`);
      if (t.source === "pr_gate" || expectedReview) {
        const gate = checks.gates.find((g) => g.taskId === taskId);
        const canDecide = t.status === "needs_you" ||
          (t.status === "blocked" && t.blocker?.startsWith("修正待ち: ") && gate?.fixTaskId != null);
        if (t.source !== "pr_gate" || !canDecide || t.activeRun || !expectedReview || t.status !== expectedReview.status ||
            !gate?.head || gate.prUrl !== t.sourceUrl || gate.head !== expectedReview.head ||
            gate.checkId == null || gate.checkId !== expectedReview.checkId ||
            t.updatedAt !== expectedReview.updatedAt || state.approvals.some((a) => a.taskId === taskId && a.status === "pending")) {
          throw new Error("PR または検品の状態が変わりました。最新の状況を確認してください");
        }
      }
      expireRun(t);
      Object.assign(t, {
        status: "done",
        queued: false, watch: null, retryAt: null,
        brief: null,
        statusLine: "手動で完了",
        result: expectedReview ? "マージ可（人が判断）。手動で完了にしました" : t.result || "手動で完了にしました",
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
      expireRun(t);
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
      const providerChanged = patch.agentProvider != null && patch.agentProvider !== state.settings.agentProvider;
      Object.assign(state.settings, patch);
      emit("settings-changed", { ...state.settings });
      if (providerChanged && state.tasks.some(t => t.resumeOnceAt || t.canScheduleResume)) {
        state.tasks.forEach(clearResume);
        emit("tasks-changed", structuredClone(state.tasks));
      }
      return { ...state.settings };
    },
    async setMode(m, taskId) {
      if (taskId == null) record("setMode", m);
      else record("setMode", m, taskId);
      if (m === "full") {
        requestedTicket = taskId ?? null;
        if (requestedTicket != null) emit("ticket-requested", null);
      }
    },
    async takeTicketRequest() {
      const id = requestedTicket;
      requestedTicket = null;
      return id;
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
