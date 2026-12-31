import { describe, expect, it } from "vitest";
import type { ChecksView, PhaseRule, Task, TaskCheck } from "../api/types";
import { buildPipeline, lastWorkerStage, reviewStateOf, stageInfo, verdictOf, PR_CLOSED } from "./dev";

const NOW = Date.parse("2026-12-19T03:00:00Z");
const item = (id: string) => ({ id, title: id, how: `${id} の確かめ方`, repos: [], enabled: true });
const stage = (phase: string, label: string, ids: string[], verifier: PhaseRule["verifier"] = "worker"): PhaseRule => ({
  phase,
  label,
  verifier,
  workflow: "",
  cautions: "",
  acceptance: ids.map(item),
});
const PLAN = stage("plan", "計画", ["goal"]);
const BUILD = stage("build", "実装", ["tests", "pr"]);
const REVIEW = stage("review", "レビュー", ["outcome", "ci"], "reviewer");
const QA = stage("qa", "QA", ["verified"]);
/** 段階の型（設定） */
const LIBRARY: PhaseRule[] = [PLAN, BUILD, QA, REVIEW];
/** よくある並び: 計画 → 実装 → レビュー */
const STAGES: PhaseRule[] = [PLAN, BUILD, REVIEW];

const t = (p: Partial<Task> & Pick<Task, "id" | "status">): Task => ({
  title: `t${p.id}`,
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
  createdAt: "2026-12-18T00:00:00Z",
  updatedAt: "2026-12-19T00:00:00Z",
  rank: p.id,
  phase: null,
  plan: [],
  ...p,
});
const PR = "https://github.com/o/api/pull/7";
const gate = (p: Partial<Task> & Pick<Task, "id" | "status">) => t({ title: "レビュー api#7 feat: 通知", source: "pr_gate", sourceUrl: PR, phase: "review", plan: [REVIEW], ...p });
/** 段階を踏む仕事 */
const dev = (p: Partial<Task> & Pick<Task, "id" | "status">, plan: PhaseRule[] = STAGES) => t({ plan, ...p });
const check = (taskId: number, phase: string, id: string, status: TaskCheck["status"], more: Partial<TaskCheck> = {}): TaskCheck => ({
  taskId,
  phase,
  id,
  title: id,
  status,
  checked: "見た",
  evidence: "根拠",
  fix: "",
  at: "2026-12-19T00:00:00Z",
  head: null,
  stale: false,
  ...more,
});
const view = (checks: TaskCheck[], more: Partial<ChecksView> = {}): ChecksView => ({ checks, links: [], gates: [], ...more });
const states = (cells: { state: string }[]) => cells.map((c) => c.state);
const only = (tasks: Task[], v: ChecksView | null = null, library = LIBRARY) => {
  const p = buildPipeline(tasks, library, v, NOW);
  return { p, row: [...p.open, ...p.closed, ...p.prs][0] };
};

describe("段階の位置", () => {
  it("並びから位置と名前を出し、並びに無い段階は id のまま位置 -1 にする", () => {
    expect(stageInfo(STAGES, "build")).toEqual({ index: 1, label: "実装" });
    expect(stageInfo(STAGES, "gone")).toEqual({ index: -1, label: "gone" });
    expect(lastWorkerStage(STAGES)).toBe(1);
    expect(lastWorkerStage([REVIEW])).toBe(-1);
  });
});

describe("仕事ごとの段階の並び", () => {
  it("回答前の人の確認だけを保留に戻し、新たな判断依頼と失敗の根拠を残す", () => {
    const task = dev({ id: 1, status: "running", phase: "build", lastAnsweredAt: "2026-12-19T00:01:00Z" });
    const failed = check(1, "build", "tests", "ng");
    const answered = check(1, "build", "pr", "human");
    const { row } = only([task], view([failed, answered]));
    expect(row.attention).toBe(false);
    expect(row.cells[1].items.map(i => i.status)).toEqual(["ng", "pending"]);
    const recent = only([task], view([failed, { ...answered, at: "2026-12-19T00:02:00Z" }])).row;
    expect(recent.attention).toBe(true);
    expect(recent.cells[1].items.map(i => i.status)).toEqual(["ng", "human"]);
  });

  it("行は、その仕事が踏む段階だけを、その仕事の順で持つ（誤字修正・大きな機能・段階を踏まない調査）", () => {
    const typo = dev({ id: 1, status: "running", phase: "build" }, [BUILD, REVIEW]);
    const feature = dev({ id: 2, status: "running", phase: "qa" }, [PLAN, BUILD, REVIEW, QA]);
    const research = t({ id: 3, status: "running" });
    const { p } = only([typo, feature, research]);
    expect(p.open.map((r) => [r.task.id, r.cells.map((c) => `${c.label}:${c.state}`)])).toEqual([
      [1, ["実装:active", "レビュー:upcoming"]],
      // レビューを途中に置いた仕事。レビューより先へ進んでいれば、レビューは済み
      [2, ["計画:passed", "実装:passed", "レビュー:passed", "QA:active"]],
    ]);
    expect(p.unplanned).toEqual([]);
  });

  it("段階を踏まない調査が途中で開発になれば、足した並びの行になる", () => {
    const before = only([t({ id: 3, status: "running" })]).p;
    expect(before.open).toHaveLength(0);
    const after = only([dev({ id: 3, status: "running", phase: "build" }, [BUILD, REVIEW])]).row;
    expect(states(after.cells)).toEqual(["active", "upcoming"]);
  });

  it("段階がまだ決まっていない進行中の仕事は、行ではなく「未決定」として出す（人の担当・終わった仕事・レビューのチケットは出さない）", () => {
    const { p } = only([
      t({ id: 1, status: "todo", plan: null }),
      t({ id: 2, status: "todo", plan: null, executor: "human" }),
      t({ id: 3, status: "done", plan: null }),
      gate({ id: 4, status: "todo", plan: null }),
    ]);
    expect(p.unplanned.map((x) => x.id)).toEqual([1]);
  });

  it("レビューの段階で待っている仕事は、そこが進行中。後ろの段階はこれから", () => {
    const { row } = only([dev({ id: 1, status: "blocked", phase: "review", blocker: "レビュー待ち" }, [BUILD, REVIEW, QA]), gate({ id: 9, status: "running" })], view([], { links: [{ taskId: 1, gateTaskId: 9 }] }));
    expect([row.at, states(row.cells), row.review]).toEqual([1, ["passed", "active", "upcoming"], "checking"]);
  });
});

describe("レビューを挟む仕事の進み方（Belph が進める）", () => {
  const link = { links: [{ taskId: 1, gateTaskId: 9 }] };
  const ok = gate({ id: 9, status: "done", result: "マージ可（head abc1234）。根拠" });

  it("PR を報告してレビュー待ちで止まった仕事は、レビューがまだ始まっていなくても、その段階が進行中", () => {
    const { row } = only([dev({ id: 1, status: "blocked", phase: "review", blocker: "レビュー待ち: api#7" }, [BUILD, REVIEW, QA])]);
    expect([row.at, states(row.cells), row.closed]).toEqual([1, ["passed", "active", "upcoming"], false]);
  });

  it("途中のレビューが通って Belph が次へ進めた仕事は、レビューが済みで、次の段階が進行中", () => {
    const { row } = only([dev({ id: 1, status: "running", phase: "qa" }, [BUILD, REVIEW, QA]), ok], view([], link));
    expect([row.at, states(row.cells)]).toEqual([2, ["passed", "passed", "active"]]);
  });

  it("途中にレビューがある仕事を最後まで終えたら完了（マージ可のまま残っている PR のために開いたままにしない）", () => {
    const { row } = only([dev({ id: 1, status: "done", phase: "qa" }, [BUILD, REVIEW, QA]), ok], view([], link));
    expect([row.closed, row.at, states(row.cells)]).toEqual([true, 3, ["passed", "passed", "passed"]]);
  });

  it("最後のレビューが通って Belph が完了にした仕事は、PR がマージされるまで人がマージする番として残り、マージされたら完了", () => {
    const task = dev({ id: 1, status: "done", phase: "review", result: "「レビュー」のレビューが通った。踏む段階は全て終わった" }, [BUILD, REVIEW]);
    const open = only([task, ok], view([], link)).row;
    expect([open.closed, open.at, states(open.cells), open.review]).toEqual([false, 1, ["passed", "passed"], "mergeable"]);
    const merged = only([task, gate({ id: 9, status: "done", result: PR_CLOSED })], view([], link)).row;
    expect([merged.closed, merged.at, states(merged.cells)]).toEqual([true, 2, ["passed", "passed"]]);
    // PR がマージされて進んだ（レビューのチケットがもう無い）場合も、全て済み
    const alone = only([task]).row;
    expect([alone.closed, alone.at, states(alone.cells)]).toEqual([true, 2, ["passed", "passed"]]);
  });
});

describe("開発のチケットの行", () => {
  it("今の段階より前は済み、今の段階は進行中、後ろはこれから。項目は結果があればその結果、無ければ未確認", () => {
    const { row } = only([dev({ id: 1, status: "running", phase: "build" })], view([check(1, "plan", "goal", "ok"), check(1, "build", "tests", "ng")]));
    expect(states(row.cells)).toEqual(["passed", "active", "upcoming"]);
    expect(row.cells[1].items.map((i) => [i.id, i.status])).toEqual([
      ["tests", "ng"],
      ["pr", "pending"],
    ]);
    expect([row.cells[1].ok, row.cells[1].ng, row.at, row.closed]).toEqual([0, 1, 1, false]);
    // 満たした数は、通った段階と今の段階の項目で数える（これからの段階は入れない）
    expect([row.ok, row.total]).toEqual([1, 3]);
  });

  it("結果が残っていない済みの段階は、済みのまま「記録なし」と分かる", () => {
    const { row } = only([dev({ id: 1, status: "running", phase: "build" })], view([]));
    expect([row.cells[0].state, row.cells[0].unrecorded]).toEqual(["passed", true]);
    expect(row.cells[1].unrecorded).toBe(false);
  });

  it("並びから消えた項目の結果も、出ているものは見せる。無効な項目は出さない", () => {
    const stages = [{ ...PLAN, acceptance: [item("goal"), { ...item("old"), enabled: false }] }];
    const { row } = only([dev({ id: 1, status: "running", phase: "plan" }, stages)], view([check(1, "plan", "removed", "ok")]));
    expect(row.cells[0].items.map((i) => [i.id, i.status, i.how])).toEqual([
      ["goal", "pending", "goal の確かめ方"],
      ["removed", "ok", ""],
    ]);
  });

  it("人の確認が要る項目がある・要対応のチケットは、人が動く行として上に来る", () => {
    const { p } = only(
      [dev({ id: 1, status: "running", phase: "plan" }), dev({ id: 2, status: "running", phase: "build" }), dev({ id: 3, status: "needs_you", phase: "plan" })],
      view([check(2, "build", "tests", "human")]),
    );
    expect(p.open.map((r) => [r.task.id, r.attention])).toEqual([
      [2, true],
      [3, true],
      [1, false],
    ]);
  });

  it("実行役の段階を最後まで終えたチケットは完了。途中の段階で手で完了にしたチケットは、その段階のまま完了に並ぶ", () => {
    const done = only([dev({ id: 1, status: "done", phase: "build" })]).row;
    expect([done.closed, done.at, states(done.cells)]).toEqual([true, 3, ["passed", "passed", "skipped"]]);
    const manual = only([dev({ id: 1, status: "done", phase: "plan" })]).row;
    expect([manual.closed, manual.at, states(manual.cells)]).toEqual([true, 0, ["active", "upcoming", "upcoming"]]);
  });

  it("取りやめたチケットは出さない。今の段階が並びに無いチケットは、どの段階にも居ない行になる", () => {
    const { p, row } = only([dev({ id: 1, status: "dropped", phase: "plan" }), dev({ id: 3, status: "running", phase: "gone" })]);
    expect(p.open.map((r) => r.task.id)).toEqual([3]);
    expect([row.at, states(row.cells)]).toEqual([-1, ["upcoming", "upcoming", "upcoming"]]);
  });
});

describe("PR のレビューの段階", () => {
  const author = dev({ id: 1, status: "done", phase: "build", result: `PR を出した ${PR}` });
  const linked = (g: Task, checks: TaskCheck[] = [], more: Partial<ChecksView> = {}) => only([author, g], view(checks, { links: [{ taskId: 1, gateTaskId: g.id }], ...more }));

  it("開発のチケットが出した PR のレビューは同じ行に載り、実行役の段階を終えたチケットはレビューの段階に居る", () => {
    const { p, row } = linked(gate({ id: 9, status: "running" }), [check(9, "review", "outcome", "ok", { head: "abc1234" })], {
      gates: [{ taskId: 9, prUrl: PR, head: "abc1234def", rounds: 1, fixTaskId: null, summary: "呼び出し元を見た" }],
    });
    expect(p.open).toHaveLength(1);
    expect([row.task.id, row.gate?.id, row.review, row.at, row.closed]).toEqual([1, 9, "checking", 2, false]);
    expect(states(row.cells)).toEqual(["passed", "passed", "active"]);
    expect(row.cells[2].items.map((i) => i.status)).toEqual(["ok", "pending"]);
    expect(row.pr).toEqual({ url: PR, label: "api#7", title: "feat: 通知", head: "abc1234", rounds: 1, summary: "呼び出し元を見た", preMerge: [] });
  });

  it("マージ可ならレビューの段階は済み。マージ・クローズされたら行は完了", () => {
    const ok = linked(gate({ id: 9, status: "done", result: "マージ可（head abc1234）。根拠" })).row;
    expect([ok.review, ok.cells[2].state, ok.closed, ok.pr?.head]).toEqual(["mergeable", "passed", false, "abc1234"]);
    const shipped = linked(gate({ id: 9, status: "done", result: PR_CLOSED })).row;
    expect([shipped.review, shipped.closed, shipped.at]).toEqual(["shipped", true, 3]);
  });

  it("まだ実行役の段階に居るチケットの PR も、レビューの様子は同じ行に出る", () => {
    const { row } = only([dev({ id: 1, status: "running", phase: "build" }), gate({ id: 9, status: "todo" })], view([], { links: [{ taskId: 1, gateTaskId: 9 }] }));
    expect([row.at, states(row.cells), row.review]).toEqual([1, ["passed", "active", "active"], "waiting"]);
  });

  it("レビューの段階を持たない仕事の PR がレビューされていれば、その段階を末尾に足して見せる", () => {
    const { row } = only([dev({ id: 1, status: "running", phase: "build" }, [BUILD]), gate({ id: 9, status: "running" })], view([check(9, "review", "ci", "ng")], { links: [{ taskId: 1, gateTaskId: 9 }] }));
    expect(row.cells.map((c) => `${c.label}:${c.state}:${c.ng}`)).toEqual(["実装:active:0", "レビュー:active:1"]);
  });

  it("開発のチケットが無い PR は、レビューの段階だけの行になり、開発ビューには出さず PR ビューにだけ出す。マージ済みは7日だけ出す", () => {
    const { p, row } = only([gate({ id: 9, status: "needs_you", needs: "決めてください" })]);
    expect([p.open.length, p.closed.length, p.prs.length]).toEqual([0, 0, 1]);
    expect([row.task.id, row.gate?.id, row.attention, row.cells.map((c) => `${c.label}:${c.state}`)]).toEqual([9, 9, true, ["レビュー:active"]]);
    const recent = gate({ id: 9, status: "done", result: PR_CLOSED, updatedAt: "2026-12-15T00:00:00Z" });
    expect(only([recent]).p.prs.map((r) => [r.review, r.closed])).toEqual([["shipped", true]]);
    expect(only([{ ...recent, updatedAt: "2026-12-01T00:00:00Z" }]).p.prs).toHaveLength(0);
  });

  it("PR ビューには、仕事が出した PR もその仕事の行で並び、PR を持たない仕事は並ばない。人が動く PR が上", () => {
    const g = (id: number, p: Partial<Task> & Pick<Task, "status">) => gate({ id, sourceUrl: `${PR.slice(0, -1)}${id}`, title: `レビュー api#${id} t`, ...p });
    const { p } = only(
      [
        author,
        dev({ id: 2, status: "running", phase: "build" }),
        g(9, { status: "running" }),
        g(10, { status: "done", result: "マージ可（head abc1234）。根拠" }),
        g(11, { status: "needs_you" }),
      ],
      view([], { links: [{ taskId: 1, gateTaskId: 9 }] }),
    );
    expect(p.prs.map((r) => [r.task.id, r.gate?.id, r.review])).toEqual([
      [11, 11, "needsYou"],
      [10, 10, "mergeable"],
      [1, 9, "checking"],
    ]);
    // 開発ビューは段階を踏む仕事だけ（PR を出した仕事は、レビューの段階を含めてそのまま出る）
    expect(p.open.map((r) => r.task.id)).toEqual([1, 2]);
  });

  it("修正のチケットの数と様子を行に持つ。修正役が人を待っていれば人の番", () => {
    const fix = (id: number, status: Task["status"]) => t({ id, status, source: "pr_fix", sourceUrl: `${PR}#belph-fix-${id}`, phase: "review", plan: [REVIEW] });
    const g = gate({ id: 9, status: "blocked", blocker: "修正待ち: #11" });
    const fixing = only([g, fix(10, "done"), fix(11, "running")]).row;
    expect([fixing.review, fixing.fix?.id, fixing.pr?.rounds, fixing.attention]).toEqual(["fixing", 11, 2, false]);
    const waiting = only([g, fix(11, "needs_you")]).row;
    expect([waiting.review, waiting.attention]).toEqual(["needsYou", true]);
    // 修正のチケットは行にしない
    expect(only([g, fix(11, "running")]).p.prs).toHaveLength(1);
  });

  it("前の push の結果しか無い間は、その段階を確かめ直し中として出す", () => {
    const { row } = only([gate({ id: 9, status: "todo" })], view([check(9, "review", "outcome", "ng", { stale: true })]));
    expect([row.cells[0].stale, row.cells[0].ng]).toEqual([true, 1]);
  });

  it("並びを持たない古いレビューのチケットは、型のレビューの段階で出す。型にも無ければ出さない", () => {
    expect(only([gate({ id: 9, status: "running", plan: null })]).row.cells.map((c) => c.label)).toEqual(["レビュー"]);
    expect(only([gate({ id: 9, status: "running", plan: null })], null, [PLAN, BUILD]).p.prs).toHaveLength(0);
  });
});

describe("レビューの様子", () => {
  it("レビューのチケットの状態と結論から決める（人が保留にしたレビューは人の番）", () => {
    const g = (p: Partial<Task> & Pick<Task, "status">) => gate({ id: 9, ...p });
    expect(reviewStateOf(g({ status: "todo" }), null)).toBe("waiting");
    expect(reviewStateOf(g({ status: "running" }), null)).toBe("checking");
    expect(reviewStateOf(g({ status: "blocked", blocker: "修正待ち: #3" }), null)).toBe("fixing");
    expect(reviewStateOf(g({ status: "blocked", blocker: "あとで見る" }), null)).toBe("needsYou");
    expect(reviewStateOf(g({ status: "done", result: "マージ可（人が判断）。手動で完了にしました" }), null)).toBe("mergeable");
    expect(reviewStateOf(g({ status: "done", result: "要修正（head abc1234）" }), null)).toBe("fixing");
    expect(reviewStateOf(g({ status: "done", result: "読めない結論" }), null)).toBe("needsYou");
    expect(verdictOf("  マージ可")).toBe("ok");
    expect(verdictOf(null)).toBe("unknown");
  });
});
