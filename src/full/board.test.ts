import { describe, expect, it } from "vitest";
import type { Approval, Task } from "../api/types";
import { currentFinding, replyPreview, resultParts, resultPreview, limitNotice, automaticStep, watchEvidence, buildBoard, formatAgo, formatDue, moveWithin, stepWithin, verificationConcern, verificationSummary } from "./board";

it("未読の抜粋が完了報告と重なれば件数に任せる。独立した返答は隠さない", () => {
  const result = "出荷済みは38件です。" + "予約分は除いています。".repeat(12);
  const preview = Array.from(result).slice(0,101).join("");
  expect(replyPreview(preview, result)).toBeNull();
  expect(replyPreview(result, result)).toBeNull();
  expect(replyPreview("予約分は4件です。", result)).toBe("予約分は4件です。");
  expect(replyPreview(preview)).toBe("出荷済みは38件です。…");
  const dense = "📚".repeat(110);
  expect(replyPreview("📚".repeat(101), dense)).toBeNull();
  expect(replyPreview("📚".repeat(101))).toBe("📚".repeat(101) + "…");
});

it("短い結果は残し、長い報告だけを文の切れ目で区切って詳細を示す", () => {
  expect(resultPreview("照合済み。未入荷1件。")).toBe("照合済み。未入荷1件。");
  expect(resultPreview("予約分のみ未入荷。"+ "照合した書籍".repeat(30))).toBe("予約分のみ未入荷。…");
  expect(resultPreview("結果\n書籍\n雑誌\n予約")).toBe("結果…");
  expect(resultPreview("📚".repeat(101))).toBe("📚".repeat(101));
});

it("長い一文の結論と根拠が、どの一覧でも引用内の疑問符や文字数で切れない", () => {
  const lead = "「返品できますか？」の問い合わせを対象に、" + "書誌情報と棚卸しの記録を照合し、".repeat(6) + "誤配送を特定しました。";
  expect(resultParts(lead + "\r\n発送は明日です。")).toEqual({ lead, body:"発送は明日です。" });
  expect(resultPreview(lead + "発送は明日です。")).toBe(lead + "…");
  expect(resultParts(lead)).toEqual({lead, body:""});
  expect(resultParts("書籍の価格は1.25倍です。"+ "本文".repeat(90)).lead).toBe("書籍の価格は1.25倍です。");
  const source = "📚".repeat(240);
  expect(resultParts(source)).toEqual({lead:"", body:source});
  expect(resultPreview(source)).toBe("報告 240文字");
});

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
  createdAt: "2026-10-13T00:00:00Z",
  updatedAt: "2026-10-13T00:00:00Z",
  phase: null,
  plan: [],
  ...p,
  rank: p.rank ?? p.id,
});

it("改善対象は今の仕事に必要なときだけ表示し、見送りの理由を次の質問と混同しない", () => {
  const finding = {id:51, selected:true, candidate:"返金予定日を表示", evidence:"メール以外では確認できない"};
  const worker = t({ id:13, status:"running", improvementFinding:finding });
  expect(currentFinding(worker)).toEqual(finding);
  const declined = { ...finding, selected:false };
  const skipped = { ...worker, improvementFinding:declined,
    brief:{ evidence:finding.evidence, reportedAt:worker.updatedAt, choices:[], nextStep:null } };
  expect(currentFinding(skipped)).toEqual(declined);
  expect(currentFinding({ ...skipped, brief:null })).toBeUndefined();
  expect(currentFinding({ ...skipped, status:"needs_you" })).toBeUndefined();
  expect(currentFinding({ ...worker, status:"done" })).toBeUndefined();
  expect(currentFinding({ ...worker, missedInstructions:[1] })).toBeUndefined();
  expect(currentFinding({ ...worker, unreadReplies:{firstId:1,lastId:1,count:1,preview:"返品済み"} })).toBeUndefined();
});

const approval = (id: string, status: Approval["status"], createdAt: string): Approval => ({
  id,
  taskId: null,
  requester: "worker",
  toolName: "Bash",
  input: {},
  summary: id,
  status,
  createdAt,
  decidedAt: null,
});

describe("過去の実行役の停止", () => {
  it.each(["HTTP 429", "Too Many Requests", "rate limit", "rate_limit", "OpenCode のモデル提供元が現在利用を制限しています。時間をおいて再試行するか、設定で利用可能なモデルを選んでください。"])("一時停止を識別する %s", error => {
    expect(limitNotice("エラーで止まりました: " + error)?.title).toBe("利用制限で一時停止");
  });
  it.each(["HTTP 429 insufficient_quota", "429 invalid_api_key", "件数 1429", "/orders/429", "ref-429", "billing: 429", "OpenCode の無料モデルの利用上限に達しました。OpenCode で利用可能なモデルを設定してください。"])("再開を勧めない %s", error => {
    expect(limitNotice("エラーで止まりました: " + error)).toBeNull();
  });
  it("質問文の中にあるエラーは質問として扱う", () => {
    expect(limitNotice("HTTP 429 の場合も通知しますか？")).toBeNull();
  });
});

describe("判断前の検証", () => {
  it("同じ実行番号と終了時刻を確認できた検証だけを報告待ちとして示す", () => {
    const task = t({ id: 1, status: "needs_you" });
    const at = task.updatedAt;
    const record = { at, label: "pytest", checkId: "new", failed: false, recovered: true, exitCode: 0 };
    const previous = { method: "在庫", observation: "不足", checkId: "old" };
    task.brief = { choices: [], evidence: null, nextStep: null, reportedAt: at, verification: [{ ...previous, outcome: "failed" }] };
    task.observedChecks = [record];
    task.openFailures = [{ ...previous, id: 1, at, currentCheckId: "new", recheckExitedAt: at }];
    expect(verificationConcern(task)).toBe("再検証で正常終了 · 報告待ち 1件");
    task.openFailures.push({ method: "注文", observation: "不足", id: 2, at });
    expect(verificationConcern(task)).toBe("未解決の検証 1件 · 注文 · ほか報告待ち 1件");
    for (const change of [{ at: "別の時刻" }, { carried: true }, { checkId: "another" }, { exitCode: null }]) {
      task.observedChecks = [{ ...record, ...change }];
      expect(verificationConcern(task)).toBe("失敗の報告 · 在庫");
    }
  });

  it("調査依頼のない連続失敗を優先し、条件の違う検証に依頼済みの表示を付けない", () => {
    const task = t({ id: 1, status: "needs_you" });
    const failed = { label: "pytest", at: task.updatedAt, failed: true, failureCount: 3, recovered: false, exitCode: 1 };
    task.observedChecks = [
      { ...failed, diagnosisAt: task.updatedAt },
      { ...failed, label: "pytest #2", failureCount: 2 },
    ];
    expect(verificationConcern(task)).toBe("同条件で2回失敗 · pytest #2");
    task.observedChecks.pop();
    expect(verificationConcern(task)).toBe("同条件で3回失敗 · pytest · 調査依頼済み");
  });

  it("同名の再実行では過去の結果を復活させず、個別の目視確認と分ける", () => {
    const task = t({ id: 1, status: "needs_you" });
    task.brief = { choices: [], evidence: null, nextStep: null, reportedAt: task.updatedAt, verification: [
      { method: "在庫照合", observation: "3件一致", outcome: "passed", checkId: "old" },
      { method: "目視", observation: "商品名を表示", outcome: "passed" },
    ] };
    const record = { label: "pytest", checkId: "new", at: task.updatedAt, failed: false, recovered: false, exitCode: 0 };
    task.observedChecks = [record];
    expect(verificationSummary(task)).toBe("未確認 1件 · 実行役の報告のみ 1件");
    expect(verificationConcern(task)).toBe("報告後に記録が更新 · 在庫照合");
    task.observedChecks = [{ ...record, checkId: "old", carried: true }];
    expect(verificationSummary(task)).toBe("未確認 1件 · 実行役の報告のみ 1件");
    task.observedChecks = [{ ...record, checkId: "old" }];
    expect(verificationConcern(task)).toBeNull();
    expect(verificationSummary(task)).toBe("実行役の報告のみ 1件 · コマンド正常終了 1件");
    task.brief.verification!.push({ method: "入荷数", observation: "3冊", outcome: "passed", checkId: "old" });
    expect(verificationSummary(task)).toBe("実行役の報告のみ 1件 · コマンド正常終了 1件");
    const current = { ...record, checkId: "old" };
    for (const records of [[{ ...current, exitCode: null }], [{ ...current, failed: true }],
      [{ ...current, exitCode: 2 }], [current, current], [{ ...current, outdated: true }]]) {
      task.observedChecks = records;
      expect(verificationSummary(task)).toBe("未確認 2件 · 実行役の報告のみ 1件");
      expect(verificationConcern(task)).not.toBeNull();
    }
  });
});

describe("GitHub の監視状況", () => {
  const url = "https://github.com/acme/book/pull/1";
  const step = (until: NonNullable<Task["watch"]>["until"], state: string, checks: string, autopilot = true) =>
    automaticStep(t({ id: 1, status: "blocked", watch: { url, until }, watchSample: { at: "2026-10-13T00:00:00Z", state, checks } }), autopilot);

  it("監視先の取得不可を条件達成と区別し、再判断が必要でも実行中とは表示しない", () => {
    const task = t({ id: 1, status: "blocked", watch: { url, until: "checks_passed" },
      watchSample: { state: "FORBIDDEN", at: "2026-10-13T00:00:00Z", checks: "SUCCESS", unavailableCount: 2 } });
    expect(automaticStep(task,true)).toBe("監視先へのアクセス拒否（連続2回）");
    expect(watchEvidence(task)).toContain("アクセス拒否（連続2回） · 条件達成は未確認");
    expect(watchEvidence(task)).not.toContain("成功");
    Object.assign(task.watchSample!, { state:"NOT_FOUND", unavailableCount:3, needsReview:true });
    expect(automaticStep(task,false)).toBe("監視先を取得できません（連続3回） · 再判断が必要 · 自動実行オフ");
    expect(automaticStep(task,true,"推進役が次の手を検討中")).toBe("推進役が次の手を検討中");
  });

  it("CI とマージの待ち条件を区別し、未マージの終了を CI 成功扱いしない", () => {
    expect(step("checks_passed", "OPEN", "FAILURE")).toBe("CI 失敗 · 再判断が必要");
    expect(step("checks_passed", "OPEN", "ERROR", false)).toContain("自動実行オフ");
    expect(step("merged", "OPEN", "FAILURE")).toBe("PR のマージ待ち · 監視中");
    expect(step("merged", "CLOSED", "SUCCESS")).toContain("未マージで終了");
    expect(step("checks_passed", "CLOSED", "SUCCESS")).toContain("未マージで終了");
    expect(step("closed", "CLOSED", "FAILURE")).toBe("前回確認時に条件達成");
    expect(step("checks_passed", "OPEN", "SUCCESS")).toBe("前回確認時に条件達成");
    expect(step("checks_passed", "MERGED", "ERROR")).toBe("前回確認時に条件達成");
    expect(step("checks_passed", "NOT_FOUND", "")).toBe("監視先を取得できません");
  });
});

describe("buildBoard", () => {
  it("状態ごとの列に振り分け、done と dropped は完了列にまとめる", () => {
    const b = buildBoard(
      [
        t({ id: 1, status: "needs_you" }),
        t({ id: 2, status: "running" }),
        t({ id: 3, status: "todo" }),
        t({ id: 4, status: "blocked" }),
        t({ id: 5, status: "done" }),
        t({ id: 6, status: "dropped" }),
      ],
      [],
    );
    expect(b.needsYou.map((x) => x.id)).toEqual([1]);
    expect(b.running.map((x) => x.id)).toEqual([2]);
    expect(b.todo.map((x) => x.id)).toEqual([3]);
    expect(b.blocked.map((x) => x.id)).toEqual([4]);
    expect(b.closed.map((x) => x.id).sort()).toEqual([5, 6]);
  });

  it("未完了は人が決めた並び順（rank）。優先度や期限では並べ替えない", () => {
    const b = buildBoard(
      [
        t({ id: 1, status: "todo", rank: 3, priority: 2 }),
        t({ id: 2, status: "todo", rank: 1, priority: 0, due: "2026-12-01" }),
        t({ id: 3, status: "todo", rank: 2.5, due: "2026-10-01" }),
        t({ id: 4, status: "blocked", rank: 0 }),
      ],
      [],
    );
    expect(b.todo.map((x) => x.id)).toEqual([2, 3, 1]);
    expect(b.blocked.map((x) => x.id)).toEqual([4]);
  });

  it("完了列は更新が新しい順", () => {
    const b = buildBoard(
      [
        t({ id: 1, status: "done", updatedAt: "2026-10-10T00:00:00Z" }),
        t({ id: 2, status: "dropped", updatedAt: "2026-10-12T00:00:00Z" }),
        t({
          id: 3,
          status: "done",
          priority: 2,
          updatedAt: "2026-10-11T00:00:00Z",
        }),
      ],
      [],
    );
    expect(b.closed.map((x) => x.id)).toEqual([2, 3, 1]);
  });

  it("承認は pending だけを、待ちが長い順に出す", () => {
    const b = buildBoard(
      [],
      [
        approval("new", "pending", "2026-10-13T02:00:00Z"),
        approval("done", "allowed", "2026-10-13T00:00:00Z"),
        approval("old", "pending", "2026-10-13T01:00:00Z"),
      ],
    );
    expect(b.approvals.map((a) => a.id)).toEqual(["old", "new"]);
  });

  it("承認待ちで needs_you になったチケットは、承認カードと二重に出さない", () => {
    const waiting = {
      ...approval("a", "pending", "2026-10-13T01:00:00Z"),
      taskId: 1,
    };
    const b = buildBoard(
      [t({ id: 1, status: "needs_you", needs: "承認待ち: Bash" }), t({ id: 2, status: "needs_you", needs: "どちらにしますか" })],
      [waiting],
    );
    expect(b.approvals.map((a) => a.id)).toEqual(["a"]);
    expect(b.needsYou.map((x) => x.id)).toEqual([2]);
  });

  it.each(["needs_you", "running", "todo", "blocked", "done", "dropped"] as const)(
    "%s のチケットは最後の承認待ちが解消してから元の列に戻す",
    (status) => {
      const task = t({ id: 1, status });
      const other = t({ id: 2, status });
      const first = { ...approval("a", "pending", task.createdAt), taskId: task.id };
      const second = { ...first, id: "b" };
      const allowed = { ...first, status: "allowed" as const };
      const tasks = [task, other];
      expect(buildBoard(tasks, [first, second])).toEqual(buildBoard([other], [first, second]));
      expect(buildBoard(tasks, [allowed, second])).toEqual(buildBoard([other], [second]));
      expect(buildBoard(tasks, [allowed])).toEqual(buildBoard(tasks, []));
    },
  );
});

describe("moveWithin / stepWithin", () => {
  it("下へ動かすと over の位置に入り、直後のチケットを beforeId にする（末尾なら null）", () => {
    expect(moveWithin([1, 2, 3, 4], 1, 3)).toEqual({
      order: [2, 3, 1, 4],
      beforeId: 4,
    });
    expect(moveWithin([1, 2, 3, 4], 2, 4)).toEqual({
      order: [1, 3, 4, 2],
      beforeId: null,
    });
  });

  it("上へ動かすと over の前に入る", () => {
    expect(moveWithin([1, 2, 3, 4], 4, 1)).toEqual({
      order: [4, 1, 2, 3],
      beforeId: 1,
    });
    expect(moveWithin([1, 2, 3, 4], 3, 2)).toEqual({
      order: [1, 3, 2, 4],
      beforeId: 2,
    });
  });

  it("動かない・列に無い時は null", () => {
    expect(moveWithin([1, 2], 1, 1)).toBeNull();
    expect(moveWithin([1, 2], 1, 9)).toBeNull();
  });

  it("キーボードでは1つずつ。端では動かない", () => {
    expect(stepWithin([1, 2, 3], 2, -1)).toEqual({
      order: [2, 1, 3],
      beforeId: 1,
    });
    expect(stepWithin([1, 2, 3], 2, 1)).toEqual({
      order: [1, 3, 2],
      beforeId: null,
    });
    expect(stepWithin([1, 2, 3], 1, -1)).toBeNull();
    expect(stepWithin([1, 2, 3], 3, 1)).toBeNull();
  });
});

describe("formatAgo", () => {
  const now = new Date(2026, 9, 13, 10, 0);
  it("分・時間・日の単位で短く出す", () => {
    expect(formatAgo(new Date(2026, 9, 13, 9, 59, 40).toISOString(), now)).toBe("たった今");
    expect(formatAgo(new Date(2026, 9, 13, 9, 55).toISOString(), now)).toBe("5分");
    expect(formatAgo(new Date(2026, 9, 13, 7, 0).toISOString(), now)).toBe("3時間");
    expect(formatAgo(new Date(2026, 9, 11, 9, 0).toISOString(), now)).toBe("2日");
  });
  it("読めない時刻は空", () => {
    expect(formatAgo("not a date", now)).toBe("");
  });
});

describe("formatDue", () => {
  const now = new Date(2026, 9, 13, 10, 0);
  it("今日・期限切れは急ぎとして出す", () => {
    expect(formatDue("2026-10-13", now)).toEqual({
      text: "今日まで",
      urgent: true,
    });
    expect(formatDue("2026-10-01", now)).toEqual({
      text: "10/1 期限切れ",
      urgent: true,
    });
    expect(formatDue("2026-11-02", now)).toEqual({
      text: "〜11/2",
      urgent: false,
    });
  });
});
