// ブラウザ単体（vite dev）で、オートメーションが動き続けている様子を見せるデモ。内容はすべて架空（ネット書店の注文 API）。

import type { MockClient } from "./mockClient";
import type { AutomationRun, RunState, RunStep, Workflow } from "./types";
import fixture from "./workflowFixture.json";

const wf = fixture.defaultWorkflow as unknown as Workflow;
const at = (secondsAgo: number) => new Date(Date.now() - secondsAgo * 1000).toISOString();

/** 通った部品1つ: [部品, 前の部品, その出口, 結果, 流れた物, 何かを動かしたか] */
type Hop = [node: string, from: string | null, port: string, result: string, items?: string[], acted?: boolean, toPort?: string];

const stepOf = ([node, from, fromPort, result, items = [], acted = false, port = "in"]: Hop): RunStep => ({
  node,
  name: wf.nodes.find((n) => n.id === node)?.title ?? node,
  from,
  fromPort,
  port: from ? port : "",
  count: items.length || 1,
  items,
  result,
  acted,
});

function functionsOf(steps: RunStep[]): string[] {
  const out = new Set([""]);
  for (const s of steps) {
    let up = wf.nodes.find((n) => n.id === s.node)?.parent;
    while (up) {
      out.add(up);
      const id: string = up;
      up = wf.nodes.find((n) => n.id === id)?.parent;
    }
  }
  return [...out];
}

let nextId = 1;
function make(hops: Hop[], ago: number, took: number | null, rest: Partial<AutomationRun> = {}): AutomationRun {
  const steps = hops.map(stepOf);
  const state: RunState = took === null ? "running" : steps.some((s) => s.acted) ? "done" : "quiet";
  return {
    id: nextId++,
    source: "flow",
    state,
    startedAt: at(ago),
    lastAt: at(ago),
    endedAt: took === null ? null : at(ago - took),
    repeats: 1,
    taskId: null,
    functions: functionsOf(steps),
    steps,
    acts: [],
    result: "",
    ...rest,
  };
}

const NO_CHANGE: Hop[] = [
  ["every_5min", null, "", ""],
  ["github", "every_5min", "out", "変化なし"],
  ["quiet", "github", "none", "3/12回"],
  ["blocked", "every_5min", "out", "該当なし"],
];
const changed = (text: string): Hop[] => [
  ["every_5min", null, "", ""],
  ["github", "every_5min", "out", "変化 1件", [text], true],
  ["new_work", "github", "out", "はい", [text]],
  ["collector", "new_work", "yes", "1件を渡した", [text], true],
  ["pushed", "github", "out", "いいえ", [text]],
  ["task_change", "github", "out", "いいえ", [text]],
  ["blocked", "every_5min", "out", "該当なし"],
];
const ciFailed = (text: string, task: string): Hop[] => [
  ["every_5min", null, "", ""],
  ["github", "every_5min", "out", "変化 1件", [text], true],
  ["new_work", "github", "out", "いいえ", [text]],
  ["pushed", "github", "out", "いいえ", [text]],
  ["task_change", "github", "out", "はい", [text]],
  ["fixable", "task_change", "yes", "はい", [text]],
  ["fix_it", "fixable", "yes", "1件", [text]],
  ["ready", "fix_it", "done", "", [task]],
  ["stages", "ready", "out", "", [task]],
  ["worker", "stages", "out", "1件を順番待ちに入れた", [task], true],
];
const plan = (task: string): Hop[] => [
  ["arrived", null, "", "", [task]],
  ["startable", "arrived", "out", "はい", [task]],
  ["planned", "startable", "yes", "いいえ", [task]],
  ["planner", "planned", "no", "1件を渡した", [task], true],
];
const start = (task: string): Hop[] => [
  ["arrived", null, "", "", [task]],
  ["startable", "arrived", "out", "はい", [task]],
  ["planned", "startable", "yes", "はい", [task]],
  ["ready", "planned", "yes", "", [task]],
  ["stages", "ready", "out", "", [task]],
  ["worker", "stages", "out", "1件を順番待ちに入れた", [task], true],
];
const reviewed = (task: string): Hop[] => [
  ["review_done", null, "", "", [task]],
  ["stale", "review_done", "out", "いいえ", [task]],
  ["needs_fix", "stale", "no", "はい", [task]],
  ["round_cap", "needs_fix", "yes", "はい", [task]],
  ["fix", "round_cap", "yes", "1件", [task], true],
  ["ready", "fix", "done", "", [task]],
  ["stages", "ready", "out", "", [task]],
  ["worker", "stages", "out", "1件を順番待ちに入れた", [task], true],
];
const stopped = (task: string): Hop[] => [
  ["settled", null, "", "", [task]],
  ["pushable", "settled", "out", "はい", [task]],
  ["push_cap", "pushable", "yes", "はい", [task]],
  ["is_dev", "push_cap", "yes", "いいえ", [task]],
  ["pusher", "is_dev", "no", "1件を渡した", [task], true],
];
const agent = (node: string, item: string): Hop[] => [[node, null, "", "", [item], true]];

const ISSUE = "新しくアサインされた Issue acme/api#231「注文履歴の絞り込み」";
const NEW_TASK = "#31 注文履歴を期間で絞り込めるようにする";

/** 開いた時に、もう残っている記録 */
function history(): AutomationRun[] {
  const min = 60;
  const work = (task: string, ago: number, took: number, result: string, rest: Partial<AutomationRun> = {}) =>
    make(agent("worker", task), ago, took, { source: "work", result, acts: [{ at: at(ago - 8), text: "Read orders.ts" }, { at: at(ago - took / 2), text: "pnpm test" }], ...rest });
  return [
    make(NO_CHANGE, 3 * min, 2, { repeats: 2, startedAt: at(8 * min) }),
    make(reviewed("#40 レビュー api#118 通知メールの送信漏れ"), 7 * min, 1),
    work("#28 送料の計算を注文単位にそろえる", 22 * min, 13 * min, "送料の計算を1か所にまとめ、PR を出した"),
    make(stopped("#15 在庫の同期が止まる原因を調べる"), 14 * min, 0),
    make(agent("pusher", "#15 在庫の同期が止まる原因を調べる"), 14 * min, 38, {
      source: "agent",
      result: "ログから再現の条件が分かったので、実行役に続きをさせた",
      acts: [{ at: at(14 * min - 6), text: "#15 チケットを読んでいる" }, { at: at(14 * min - 30), text: "#15 実行役に再開させている" }],
    }),
    make(ciFailed("PR acme/api#118 の CI: SUCCESS → FAILURE", "#28 送料の計算を注文単位にそろえる"), 23 * min, 2),
    make(NO_CHANGE, 28 * min, 2, { repeats: 5, startedAt: at(48 * min) }),
    work("#26 領収書の宛名が空の時の表示", 41 * min, 6 * min, "API error: 529 overloaded", { state: "error" }),
    make(start("#26 領収書の宛名が空の時の表示"), 42 * min, 0),
    make(agent("planner", "#26 領収書の宛名が空の時の表示"), 43 * min, 24, { source: "agent", result: "#26 は設計・実装・レビューの3段階で進める" }),
    make(plan("#26 領収書の宛名が空の時の表示"), 43 * min, 0),
  ];
}

/** 同じログを開いている間に新しい実行が割り込む状況を、実時間に依存せず再現する。 */
export function sampleRuns() {
  const earlier = history();
  const done = make(changed(ISSUE), 14, 2);
  const worker = make(agent("worker", "#30 注文確認メールの文面を直す"), 8, null, {
    source: "work", acts: [{ at: at(3), text: "Grep findOrders" }],
  });
  const incoming = make(agent("collector", ISSUE), 0, null, { source: "agent" });
  return { earlier, done, worker, incoming };
}

/** デモの時計で記録を流し続ける。40秒でひと回りする */
export function playDemoEngine(client: MockClient) {
  client.runs.push(...history());
  const put = (run: AutomationRun, removed: number | null = null) => {
    const i = client.runs.findIndex((r) => r.id === run.id);
    if (i < 0) client.runs.unshift(run);
    else client.runs[i] = run;
    client.emit("automation-run", { run: structuredClone(run), removed });
  };
  const later = (sec: number, f: () => void) => setTimeout(f, sec * 1000);

  /** AI を動かし、acts を順に出してから終わる。終わりまでの秒を返す */
  const ai = (hops: Hop[], source: "agent" | "work", acts: string[], every: number, result: string, then?: () => void) => {
    const run = make(hops, 0, null, { source });
    put(run);
    acts.forEach((text, i) => later(every * (i + 0.6), () => put(Object.assign(run, { acts: [...run.acts, { at: at(0), text }] }))));
    later(every * (acts.length + 0.6), () => {
      put(Object.assign(run, { state: "done", endedAt: at(0), result }));
      then?.();
    });
  };

  const worker = (task: string, result: string) =>
    ai(agent("worker", task), "work", ["Read orders.ts", "Grep findOrders", "Edit orderFilter.ts", "Edit orderFilter.test.ts", "pnpm test", "git diff --stat", "pnpm lint", "gh pr create"], 4, result);
  worker("#30 注文確認メールの文面を直す", "文面を直し、PR を出した");

  const round = () => {
    // GitHub を見に行っている間は、途中までの記録が動いて見える
    const hops = changed(ISSUE);
    const run = make([hops[0], ["github", "every_5min", "out", "GitHub を見ている"]], 0, null);
    put(run);
    later(2, () => {
      const steps = hops.map(stepOf);
      put(Object.assign(run, { steps, functions: functionsOf(steps), state: "done", endedAt: at(0) }));
      later(1.5, () =>
        ai(agent("collector", ISSUE), "agent", ["チケットの一覧を見ている", "gh issue view 231", "業務の説明を読んでいる", "チケットを作っている"], 2, "1件をチケットにした: 注文履歴を期間で絞り込めるようにする", () => {
          put(make(plan(NEW_TASK), 0, 0));
          later(1.5, () =>
            ai(agent("planner", NEW_TASK), "agent", ["#31 チケットを読んでいる", "Read orders.ts", "#31 踏む段階を決めている"], 2, "#31 は設計・実装・レビューの3段階で進める", () => {
              put(make(start(NEW_TASK), 0, 0));
              later(1.5, () => worker(NEW_TASK, "期間の絞り込みを足し、PR を出した"));
            }),
          );
        }),
      );
    });
  };
  later(5, round);
  setInterval(round, 40_000);
}
