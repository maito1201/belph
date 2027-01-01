// Vite の製品ビルドとは別の入口。実ユーザーの設定、タスク、エージェントを参照しない。
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createMockClient, demoFactoryTasks, demoFirstRun, demoSnapshot, demoWorkspaceTicket } from "../../src/api/mockClient";
import { sampleRuns } from "../../src/api/demoRuns";
import { formatTime } from "../../src/full/board";
import FullApp from "../../src/full/FullApp";
import MiniApp from "../../src/mini/MiniApp";
import "../../src/styles/tokens.css";

const example = location.search.slice(1);
const paired = example.startsWith("switch-");
const scene = paired ? example.slice(7) : example;
const mini = scene.startsWith("mini");
const data = demoSnapshot();
data.tasks.push(...demoFactoryTasks());
const s = scene.startsWith("setup") ? demoFirstRun(data) : data;
if (scene === "setup-policy-long") {
  s.settings.onboardingChapter = 2;
  s.settings.autoPrompts.autonomy = [
    "在庫の不一致は、入荷と返品の順に履歴を照合する。",
    "実際の注文に変更を加えず、書店のテスト用データで再現する。",
    "複数の支店で起きた場合は、支店ごとに入荷時刻と棚卸し時刻の差を確認する。同じ注文を二度数えていないかを先に調べる。",
    "キャンセルした注文と発送した注文を分ける。返品の処理が済んだ注文も確かめる。",
    "倉庫と店頭で取り置きを同時に受け付けても、残りの冊数が負の値にならないことを確かめる。",
    "同じ本の通常版と文庫版を別の在庫として扱い、書名が同じでも混ぜない。",
    "予約が取り消された場合は、取り置きの分が在庫に戻っていることを確認する。",
    "検証では未入荷、最後の一冊、在庫切れの三つを試す。失敗した場合は再現手順と原因を記録してから直す。",
    "注文と在庫のテストを実行して、数量が一致した例をレビューに添える。",
    "本番の在庫数を変更する前に、店長の確認を取る。",
  ].map(line => "- " + line).join("\n");
} else if (scene.startsWith("setup")) s.settings.onboardingChapter = Number(scene.slice(5));
const declinedEdit = {
  action: "file", intent: "edit", decision: "deny",
  feedback: "在庫表は変更せず、差を報告してください",
  plannedReason: "返品分を引いた在庫数に直します。",
};
const plannedReason = declinedEdit.plannedReason;
if (["approval-files", "mini-file", "mini-reread", "repeat-edit", "repeat-write", "read-flow", "read-return", "mini-edit", "edit-file", "mini-write", "write-file"].includes(scene)) {
  const parentDir = "D:\\書店\\仕入れ";
  const request = (name: string, read: boolean) => {
    const filepath = parentDir + "\\" + name;
    return {
      ...s.approvals[0], id: read ? "a-1" : "a-2", summary: parentDir, toolName: "OpenCode",
      input: { toolCallId: name, rawInput: { filepath, parentDir },
        belphWorkspace: { cwd: "D:\\書店\\受注", relation: "outside" },
        belphApproval: { source: "opencode", action: read ? "read" : "file", target: filepath,
          prior: read ? { allowed: 2, denied: 1 } : undefined },
        ...(read && { belphRepeatRead: filepath }),
      },
    };
  };
  const inventory = request("新刊の在庫.csv", true);
  if (scene === "read-return") {
    const ticket = s.tasks.find(t => t.id === 13)!;
    s.tasks.push({ ...ticket, id:18, rank:18, title:"新刊の在庫を照合", activeRun:18,
      sessionId:"opencode:inventory", activity:"", statusLine:"入荷数と返品数を照合中",
      detail:"新刊の入荷数と返品数を在庫表と照合する" });
    inventory.taskId = 18;
    s.tasks = s.tasks.filter(t => t.id !== 12);
  }
  if (scene === "mini-reread") Object.assign(inventory.input.belphApproval, {previous:declinedEdit});
  const edit = request("新刊の在庫.csv", false);
  Object.assign(edit.input.belphApproval, { intent:"edit", plannedReason, prior: { allowed: 1, denied: 0 } });
  if (scene === "repeat-edit" || scene === "repeat-write") Object.assign(edit.input.belphApproval, {
    previous: scene === "repeat-edit"
      ? { ...declinedEdit, feedback: "返本と返品を別の列に分け、入荷数には含めずに、集計欄にそれぞれの件数を残してください。元の仕入れ日と書店名、出版社名も残してください。" }
      : {action:"file", intent:"edit", decision:"allow", plannedReason},
    intent: scene === "repeat-edit" ? "edit" : "write",
    plannedReason: scene === "repeat-edit" ? "返本と返品を分け、どちらも入荷数から外します。" : "集計欄に出版社ごとの合計を追記します。",
  });
  const write = scene === "mini-write" || scene === "write-file";
  if (write) Object.assign(edit.input.belphApproval, {
    intent:"write", plannedReason:"二重に記録された返品分を除き、取次から届いた訂正数と今週の実際の入荷数を照合して、来週の発注に使う集計表に書き込みます。",
  });
  s.approvals = scene === "read-flow" || scene === "read-return" || scene === "mini-reread" ? [inventory] : write || scene === "repeat-write" || scene.endsWith("edit") || scene === "edit-file"
    ? [edit] : [inventory, request("新刊の予約.csv", false)];
  if (scene === "mini-edit" || scene === "edit-file") {
    if (scene === "mini-edit") Object.assign(s.tasks.find(t => t.id === 12)!, {sessionId:"opencode:inventory", title:"新刊の在庫を照合"});
    s.tasks.find(t => t.id === 12)!.readGrants = [{ id: "inventory", path: edit.input.rawInput.filepath, uses: 1 }];
  }
}
if (scene === "read-manage" || scene === "read-failure") {
  const t = s.tasks.find(t => t.id === 13)!;
  t.title = "店舗別の入荷と予約数を確認して、次回の仕入れリストと週次レポートを更新する";
  t.readGrants = [
    { id:"shop", path:"D:\\書店\\仕入れ\\在庫.csv", uses:3 },
    { id:"online", path:"D:\\書店\\オンライン注文\\在庫.csv", uses:0 },
  ];
}
// 同じ呼び出し元で一覧取得・作成・作成後の検査を区別できること。Git は起動しない。
function worktreeRequest(step: "list" | "create" | "verify" | "mixed") {
  const steps = {
    list: ["git -C D:/books/shop worktree list", "在庫の修正に使える作業場所を確認します。"],
    create: ["git -C D:/books/shop -c core.autocrlf=input worktree add -b stock D:/books/stock main", "返品分の計算を修正する作業場所を分けます。"],
    verify: ["git worktree list\ngit rev-parse --show-toplevel\ngit status --short", "作業場所と修正前の状態を確認します。"],
    mixed: ["git worktree list\npnpm run update-stock", "返品の処理を確認します。"],
  };
  const [body, reason] = steps[step];
  const command = '"C:\\\\WINDOWS\\\\System32\\\\WindowsPowerShell\\\\v1.0\\\\powershell.exe" -Command \'' + body + "'";
  const cwd = step === "verify" ? "D:/books/stock" : "D:/books/shop";
  return { ...s.approvals[0], id:"git-" + step, taskId:13, summary:"Bash: " + command.slice(0, 76) + "…",
    input:{ command, cwd, reason, commandActions:[{type:"unknown",command:body}],
      ...(step === "mixed" ? {} : {
        availableDecisions:["accept","decline"], proposedExecpolicyAmendment:["git","worktree"],
        environmentId:"bookshop", itemId:"shop-" + step, threadId:"returns", turnId:"stock",
        kind:"commandExecution", startedAtMs:Date.now(),
      }),
      belphApproval:{ source:"codex",action:"command",target:command } } };
}
const gitScene = ["git-worktree","git-list","git-mixed","git-extra","git-unknown","git-path","mini-worktree-path","mini-worktree","mini-worktree-long"].includes(scene);
if (gitScene) {
  s.tasks = s.tasks.filter(t => t.id === 13 || t.id === 15);
  const t = s.tasks.find(t => t.id === 13)!;
  Object.assign(t, {
    title:"返品時の在庫を修正", detail:"返品を受け付けた時点で販売可能数を更新します。",
    source:"chat", statusLine:"修正用の作業場所を準備", activity:"", cwd:"D:/books/shop",
    statusDigest:{previous:"running",count:1,through:64}, status:"needs_you",
    needs:"操作の承認待ち", statusChanges:[{at:t.updatedAt,previous:"running",current:"needs_you",reason:"操作の承認待ち"}],
  });
  const request = worktreeRequest(scene === "git-mixed" ? "mixed" : scene === "git-list" ? "list" : "create");
  if (scene === "git-path" || scene === "mini-worktree-path") {
    // 作業フォルダーと -C が異なる。長い作成先でも対象と許可範囲を区別する。
    const body = "git -C D:/store/books/shop -c core.autocrlf=input worktree add -b stock D:/projects/books/retail/stock-returns main";
    const command = request.input.command.replace(request.input.commandActions[0].command, body);
    request.input.command = request.input.belphApproval.target = command;
    request.input.commandActions[0].command = body;
    t.cwd = request.input.cwd = "D:/store/books/shop/inventory";
    request.summary = "Bash: " + command.slice(0, 76) + "…";
  }
  if (scene === "git-extra" || scene === "git-unknown") {
    const command = "git worktree list";
    Object.assign(request, {summary:command,input:{command,cwd:"D:/books/shop",
      additionalPermissions:{fileSystem:{write:["D:/books/stock"]}, ...(scene === "git-unknown" && { network:{ enabled:true } })},
      belphApproval:{ source:"codex",action:"command",target:command }}});
  }
  if (scene === "mini-worktree-long") {
    request.input.reason = "返品の修正をほかの作業と分けます。作成先の在庫表で、取り寄せ中と取り置き中の冊数を別々に計上できているか確かめます。予約分は次回の入荷時に在庫へ戻します。品切れの注文は入荷予定が決まるまで保留にします。";
  }
  s.approvals = [request];
  s.chat = [];
}
if (scene === "approval-codex" || scene === "mini-command") {
  const command = "pnpm test-orders\npnpm test-returns";
  Object.assign(s.approvals[0], { toolName: "Codex", summary: "pnpm test-orders …",
    input: { command, cwd: "D:\\書店\\受注", reason: "注文と返品の両方を再検証します。",
      belphApproval: { source: "codex", action: "command", target: command } } });
}
if (scene === "approval-standalone") {
  const request = { ...s.approvals[0], taskId: null, requester: "secretary" };
  s.approvals = ["codex", "mcp"].map((source, i) => {
    const command = i === 0 ? "books list" : "books stock";
    return { ...request, id: source, summary: command, input: { command, belphApproval: { source, action: "command", target: command } } };
  });
}
if (scene === "approval-opencode") {
  const dir = "D:\\書店\\仕入れ";
  const command = "pnpm run inventory -- --source " + dir;
  Object.assign(s.approvals[0], { toolName: "OpenCode", summary: "在庫の差分を確認",
    input: { toolCallId: "inventory", kind: "other", locations: [{ path: dir }],
      rawInput: { command, directories: [dir], patterns: [dir + "\\*"] },
      belphWorkspace: { cwd: "D:\\書店\\受注", relation: "outside" },
      belphApproval: { source: "opencode", action: "command", target: command } } });
}
if (scene === "mini-long-command") {
  const command = Array.from({ length: 18 }, (_, n) => "pnpm test --order=" + (n + 1)).join("\n");
  Object.assign(s.approvals[0], { toolName: "Bash", summary: "pnpm test …", input: { command } });
}
if (scene === "command") {
  s.approvals[0].summary = "Bash: pnpm test …";
  s.approvals[0].input = {command:"pnpm test-orders && pnpm test-returns"};
}
if (scene === "pstack-worker" || scene === "pstack-rules" || scene === "followup" || scene === "reply-excerpt") {
  s.settings.pstack = true;
  if (scene === "pstack-worker") s.settings.workProfile = "## 役割\nネット書店の担当者";
  const worker = s.tasks.find(t => t.id === 13)!;
  Object.assign(worker,{pstackActive:true,sessionId:"opencode:orders"});
  if (scene === "pstack-rules") Object.assign(worker, {
    title: "注文の二重計上を防ぐテストを追加",
    detail: "注文を取り込み直した場合に、同じ注文を2回数えないことをテストで保証する。",
    statusLine: "注文番号の重複を確認中",
  });
}
if (scene === "review-reported" || scene === "review-unconfirmed") {
  const gate = s.tasks.find(t => t.id === 31)!;
  if (scene === "review-unconfirmed") gate.result = "マージ可（head 1b7e3f0）。旧版での配信を確認。";
  gate.statusDigest = {previous:"running", count:1, through:43};
  gate.statusChanges = [{previous:"running", current:gate.status, at:gate.updatedAt, reason:gate.result!}];
  s.tasks = [gate, s.tasks.find(t => t.id === 8)!];
  s.approvals = [];
}
if (scene === "few-active" || scene === "few-busy" || scene === "no-intervention") {
  s.engine.secretaryBusy = scene === "few-busy";
  const sample = s.tasks.find(t => t.id === 8)!;
  s.tasks = [s.tasks.find(t => t.id === 9)!, ...["返品の受付", "週報の作成", "在庫の照合", "検品", "送料の確認", "伝票の整理", "棚卸し", "出荷"].map((title,i) =>
    ({...sample, id: 101+i, title, status: "done" as const, result: title + "を終えました"}))];
  if (scene === "no-intervention") s.tasks[0] = {...s.tasks[0], status:"running", needs:null};
  s.approvals = [];
}
if (scene === "empty") {
  s.tasks = [];
  s.approvals = [];
  s.chat = [];
}
if (scene === "startup") {
  s.settings.autopilot = true;
  s.engine.workerWaits = {};
  s.engine.startupWaits = {};
  for (const id of [15,16]) {
    const task = s.tasks.find(t => t.id === id)!;
    Object.assign(task, { queued:true, executor:"background", plan:[] });
    s.engine.workerWaits[id] = "起動待ち · 基本手順が見つかりません";
    s.engine.startupWaits[id] = {cause:"pstack", updatedAt:task.updatedAt};
  }
}
const dueReservation = ["reserve-wait", "reserve-late", "reserve-workspace"].includes(scene);
const reopenedLimit = ["limit-reopened", "limit-reopened-unknown", "mini-reopened-unknown"].includes(scene);
if (dueReservation || reopenedLimit || ["reserve","limit-reset","limit-unknown","reserve-expired","reservation-receipt","reply-stop","mini-reserve","throttled","handover","retry","retry-off","mini-throttled","mini-retry"].includes(scene)) {
  const task = s.tasks.find(t => t.id === 13)!;
  s.settings.autopilot = false;
  s.tasks = [task];
  s.approvals = [];
  Object.assign(task, {
    status: "needs_you", statusLine: "実行役の利用制限で停止", activity: "",
    needs: "実行役の利用制限で止まりました。停止時に自動実行がオフだったため、再試行は予約されていません。時間をおいて再開してください。",
  });
  s.chat = [
    { id:1, role:"user", text:"今週の注文数を確認して", at:task.updatedAt },
    { id:2, role:"activity", text:"アシスタントの利用制限で応答が止まりました。自動再送はしません。時間をおいて、作業状況を確認してから再度依頼してください。", at:task.updatedAt },
  ];
}
if (["retry","retry-off","mini-retry"].includes(scene)) {
  const task = s.tasks[0];
  const retryAt = new Date(Date.now() + 35 * 60000).toISOString();
  Object.assign(task, {
    status:"blocked", queued:true, retryAt, needs:null,
    blocker:"実行役の5時間枠を使い切りました",
    statusDigest:{previous:"running", count:2, through:1},
    statusChanges:[{at:task.updatedAt,previous:"running",current:"blocked",reason:"一時エラー"}],
  });
  s.settings.autopilot = scene !== "retry-off";
  s.engine.rateLimitUtilization = 1;
  const checkAt = formatTime(new Date(Date.now() + 10 * 60000).toISOString());
  if (s.settings.autopilot) s.engine.workerWaits = {13:`5時間枠 100% 使用 · 上限 95% · ${checkAt} に再判定`};
}
if (dueReservation || reopenedLimit || ["reserve","limit-reset","limit-unknown","reserve-expired","reservation-receipt","mini-reserve"].includes(scene)) {
  const task = s.tasks[0];
  // 回答、停止、予約、再開予定の順。予定を15分過ぎた状態でも停止時刻を後にしない。
  if (dueReservation) task.updatedAt = new Date(Date.now() - 32 * 60000).toISOString();
  const at = new Date(Date.parse(task.updatedAt) - 6 * 60000).toISOString();
  const received = scene === "reservation-receipt";
  task.sessionId = "codex:bookstore";
  if (received) task.needs = "実行役の利用制限で止まりました。予約した1回の再開でも利用制限が続いています。時間をおいて再開してください。";
  task.statusChanges = [{previous:"running", current:"needs_you", at:task.updatedAt, reason:task.needs}];
  task.statusDigest = {previous:"running", count:4, through:43};
  if (scene === "mini-reserve") task.resumeOnceAt = new Date(Date.now() + 15 * 60000).toISOString();
  else if (dueReservation) {
    task.resumeOnceAt = new Date(Date.parse(task.updatedAt) + 17 * 60000).toISOString();
    s.engine.resumeWaits = { [task.id]: { at: task.resumeOnceAt, cause:
      scene === "reserve-late" ? "limit" : scene === "reserve-workspace" ? "workspace" : "capacity" } };
    if (scene === "reserve-late") {
      s.engine.rateLimitUtilization = 1;
      s.engine.rateLimitExpiresAt = Math.floor(Date.now()/1000) + 7200;
      s.engine.resumeAtLimit = s.engine.rateLimitExpiresAt;
    }
  } else task.canScheduleResume = true;
  if (task.resumeOnceAt && !(Date.parse(at) < Date.parse(task.updatedAt) && Date.parse(task.updatedAt) < Date.parse(task.resumeOnceAt)))
    throw new Error("回答・停止・再開予定の順に時刻を設定してください");
  task.latestDecision = {
    answerId: 41, at, question: "週報の売上に含める注文はどれですか？", answer: "2番でお願いします。",
    previousReport: {
      choices: [
        {label:"すべての注文", consequence:"予約分を含む",recommended:false},
        {label:"出荷済みの注文", consequence:"予約分は出荷した週に計上",recommended:true},
      ],
      evidence:"注文は42件、うち出荷済みは38件です。", nextStep:null,
    },
    ...(received && {receivedAt:task.updatedAt, firstReportAt:task.updatedAt}),
  };
}
if (scene === "reserve-expired") {
  const task = s.tasks[0];
  Object.assign(task.latestDecision!, {
    question:"週報で比較する販売数には、まだ出荷されていない予約注文と、店頭受け取りの注文も含めますか？",
    answer:"出荷済みの注文だけにしてください。店頭受け取りの分は別にまとめて、先週と比較できるようにしてください。未出荷の予約分は翌週に回してください。",
  });
}
if (scene === "handover") {
  const paused = s.tasks[0];
  paused.statusDigest = {previous:"todo", count:14, through:34};
  paused.statusChanges = [{at:paused.updatedAt,previous:"running",current:"needs_you",reason:paused.needs!}];
  const reports = [
    ["在庫差を確認", "棚卸しの差はありません。"],
    ["注文の重複を確認", "重複はありません。"],
    ["売上を集計", "今週の売上は前週比で8%増えました。"],
    ["欠品の確認", "予約分を除いて3冊の補充が必要です。"],
    ["入荷の予定を確認", "金曜の午後に入荷します。"],
    ["返品の原因を調査", "破損による返品が2件ありました。"],
  ];
  const sample = demoSnapshot().tasks.find(t => t.id === 8)!;
  reports.forEach(([title,summary],i) => {
    const at = new Date(Date.parse(paused.updatedAt) - (i+1)*60000).toISOString();
    const days = ["月", "火", "水", "木", "金", "土", "日"];
    const detail = days.map((day,j) => {
      const orders = 68 + ((i+j)*29 % 43);
      const reserve = j + i;
      return `${day}曜日 注文 ${orders}件、発送 ${orders-reserve}件、予約 ${reserve}件。\n` +
        `駅前店 ${orders-43}件、北口店 25件、通販 18件。発送分を売上に計上し、予約分は入荷日と照合しました。\n` +
        `翌営業日への持ち越しは${reserve}件です。倉庫の在庫引当と店舗の予約台帳で件数は一致しています。`;
    });
    const result = i < 2 ? summary : [summary,"店舗別の集計",...detail,"照合資料は週次報告に添付しました。"].join("\n\n");
    s.tasks.push({...sample,id:101+i,title,result,updatedAt:at,
      statusChanges:[{previous:"running",current:"done",at,reason:summary}],
      statusDigest:i < 2 ? {previous:"todo",count:i ? 1 : 5,through:31-i} : undefined});
  });
}
if (scene === "report-quote") {
  const task = s.tasks.find(t => t.id === 8)!;
  const report = [
    "店頭受け取りの注文を取り消したあとに「在庫はいつ戻りますか？」という問い合わせが続いたため、先月の予約台帳と出荷記録を支店別に照合し、三つの支店で、キャンセルした注文の在庫が翌朝まで販売可能数に戻らないことを確認しました。",
    "店頭で取り消した注文のうち、処理日と在庫反映日が違うものは合計で12件でした。駅前店が6件、北口店が4件、中央店が2件です。",
    "在庫の反映は毎朝6時です。閉店後に端末を再起動しても、集計時刻は変わりません。",
    "キャンセル直後に在庫を戻す変更は、今回の調査には含めていません。",
  ].join("\n\n");
  Object.assign(task, {title:"取り消し後の在庫を照合", result:report, statusLine:"在庫の照合を完了",
    statusChanges:[{previous:"running",current:"done",at:task.updatedAt,reason:report}],
    statusDigest:{previous:"running",count:1,through:44}});
  s.tasks = [task];
  s.approvals = [];
}
const answer = scene === "reply-excerpt" ?
  "出荷済みは38件です。店頭受け取り分と、倉庫からの配送分に分けて集計しました。店頭で引き渡しが済んだ15件と、倉庫から配送済みの23件が対象です。取り置きの延長や支店間の移送は出荷数に含めていません。発送後に届け先が変わった2件は重複を除いています。\n\n予約の4件は集計から外しました。このうち3件は入荷待ちで、1件は受取日の指定待ちです。" :
  "出荷済みは38件です。予約の4件は集計から外しました。";
if (scene === "followup" || scene === "reply-excerpt") {
  const worker = s.tasks.find(t => t.id === 13)!;
  // store.rs の substr(text,1,101) と同じ文字数。返答本文はイベントに残る。
  worker.unreadReplies = {firstId:52, lastId:52, count:1, preview:Array.from(answer).slice(0,101).join("")};
}
if (scene === "returning") {
  const work = s.tasks.find(t => t.id === 13)!;
  work.unreadReplies = {firstId:52, lastId:52, count:1, preview:answer};
  work.workerSteps = [
    {text:"予約を除いて注文を集計",status:"completed"},
    {text:"出荷記録と照合",status:"inProgress"},
    {text:"差がある注文を抽出",status:"pending"},
  ];
  const done = s.tasks.find(t => t.id === 8)!;
  done.statusDigest = {previous:"running",count:1,through:43};
  done.statusChanges = [{previous:"running",current:done.status,at:done.updatedAt,reason:done.result ?? "集計が完了しました"}];
  const missed = s.tasks.find(t => t.id === 15)!;
  missed.missedInstructions = [49];
}
if (scene === "updates") {
  const task = s.tasks.find(t => t.id === 13)!;
  task.unreadReplies = {firstId: 1, lastId: 2, count: 2, preview: "予約分を除いて、出荷済みの注文を集計しました。"};
  task.statusChanges = [{previous:"todo", current:"running", at:task.updatedAt, reason:"今週の注文を集計"}];
}
if (scene === "long") {
  const task = s.tasks.find(t => t.id === 9)!;
  task.title = "予約商品の注文と在庫引当を管理するライブラリを更新し、注文確定後の通知を確認する";
  task.needs = "予約商品のライブラリに互換性のない変更があります。今回は小規模な更新に絞り、メジャー更新を次回に回してよいですか？";
  task.cwd = "example-shop/packages/checkout/src/booking/VerifyPreorderInventoryBeforeProcessingPayment";
  s.tasks.find(t => t.id === 13)!.statusLine = "注文情報の差分を確認しています。集計が終わり次第、販売日ごとの在庫引当を照合します。";
  s.approvals[0].summary = "pnpm --filter @bookshop/orders exec vitest run packages/checkout/src/booking/VerifyPreorderInventoryBeforeProcessingPayment.test.ts";
  s.approvals[0].input = {command:s.approvals[0].summary};
}
const chosen = {
  id:85, selected:true, candidate:"注文履歴に返金予定日を表示",
  evidence:"返金の予定日はメールにしか載っておらず、注文履歴から確認できません。",
};
const dismissed = {
  id:82, selected:false, candidate:"注文履歴に返品の受付日を表示",
  evidence:"店頭と配送のどちらで返品しても、受付日はすでに注文履歴に載っています。",
};
if (scene === "finding" || scene === "finding-question") {
  s.approvals = [];
  const worker = s.tasks.find(t => t.id === 13)!;
  s.tasks = [worker];
  const question = scene === "finding-question";
  Object.assign(worker, {
    title:"返品後の問い合わせを減らす", sessionId:"codex:bookstore", activity:"", pstackActive:false,
    status:question ? "needs_you" : "running",
    statusLine:question ? "表示の範囲を確認" : "返金についての問い合わせを調査中",
    needs:question ? "カード会社によって日付が変わる場合、目安の日数だけを表示してよいですか？" : null,
    improvementFinding:question ? chosen : dismissed,
    brief:{ reportedAt:worker.updatedAt, choices:[], nextStep:null,
      evidence:question ? "カード会社から正確な日付が届くのは返金処理の後です。" : dismissed.evidence },
  });
}
if (["shared-reset", "shared-updates", "one-notice"].includes(scene)) {
  const done = s.tasks.find(t => t.id === 8)!;
  const worker = s.tasks.find(t => t.id === 13)!;
  const stopped = (id:number, title:string) => ({
    ...worker, id, title, rank:id, status:"needs_you" as const, activity:"", statusLine:"実行役の利用制限で停止",
    needs:"実行役の利用制限で止まりました。自動再試行の予約はありません。",
    updatedAt:new Date(Date.now() - id * 30000).toISOString(),
    sessionId:"22222222-2222-4222-8222-2222222222" + id,
    canScheduleResume:true, canScheduleResumesOnce:true,
  });
  s.tasks = [
    { ...worker, id:9, rank:9, title:"今週の売上を確定", status:"needs_you", statusLine:"集計範囲の確認",
      needs:"予約分も含めますか？", activity:"", sessionId:"33333333-3333-4333-8333-333333333333" },
    stopped(13, "週次レポートの下書き"), stopped(18, "返品分の在庫を照合"), stopped(19, "出荷済みの注文を集計"),
  ];
  s.approvals = [];
  s.chat = [];
  s.settings.autopilot = false;
  s.settings.onboardingDone = true;
  for (const [i, task] of s.tasks.entries()) {
    task.statusDigest = { previous: "running", count: 1, through: 41 + i };
    task.statusChanges = [{ at:task.updatedAt, previous:"running", current:"needs_you", reason:task.needs }];
  }
  if (scene === "one-notice") s.tasks = s.tasks.slice(0,1);
  if (scene === "shared-updates") {
    done.statusDigest = { previous:"running", count:1, through:45 };
    done.statusChanges = [{ at:done.updatedAt, previous:"running", current:"done", reason:done.result }];
    s.tasks.push(done);
  }
  const reset = new Date();
  reset.setDate(reset.getDate() + 1);
  reset.setHours(9, 30, 0, 0);
  s.engine.rateLimitUtilization = 1;
  s.engine.rateLimitExpiresAt = s.engine.resumeAtLimit = reset.getTime() / 1000;
}
if (scene === "mini-question" || scene === "mini-idle") s.approvals = [];
if (scene === "mini-idle") s.tasks = [];
if (scene === "mini-mixed" || scene === "mini-late") {
  s.approvals = [];
  const worker = s.tasks.find(t => t.id === 13)!;
  const stopped = { ...worker, status:"needs_you" as const, priority:2, activity:"", brief:null,
    updatedAt:new Date(Date.now() - 30 * 60000).toISOString(), needs:"実行役の利用制限で止まりました。" };
  const other = { ...stopped, id:27, title:"返品された本の在庫確認" };
  if (scene === "mini-mixed") {
    const question = { ...s.tasks.find(t => t.id === 9)!, priority:1, brief:null, title:"今週の売上を確定",
      needs:"未出荷の予約分も今週の売上に含めますか？" };
    s.tasks = [stopped, other, question, { ...question, id:28, priority:0, title:"取り置き期限", needs:"週末も受け取れるようにしますか？" }];
  } else {
    const at = new Date(Date.now() - 15 * 60000).toISOString();
    s.tasks = [other, { ...stopped, resumeOnceAt:at },
      { ...worker, id:28, status:"blocked", queued:true, retryAt:new Date(Date.now() + 60000).toISOString() }];
    s.engine.resumeWaits = { [worker.id]:{ at, cause:"limit" } };
    s.engine.resumeAtLimit = Math.floor(Date.now()/1000) + 7200;
    s.engine.rateLimitUtilization = 1;
  }
}
if (["mini-delivery","lost-feedback","quiet-worker"].includes(scene)) {
  s.approvals = [];
  const worker = s.tasks.find(t => t.id === 13)!;
  s.tasks = [worker];
  worker.sessionId = "codex:bookstore";
  if (scene === "quiet-worker") {
    worker.quietSince = new Date(Date.now() - 12 * 60000).toISOString();
    worker.updatedAt = worker.quietSince;
  } else {
    worker.missedInstructions = [54];
    if (mini) worker.uncertainInstructions = [55];
  }
}
if (scene === "mini-difference" || scene === "mini-source") {
  s.approvals = [];
  const worker = s.tasks.find(t => t.id === 13)!;
  Object.assign(worker, {
    id:18, title:"新刊の在庫を照合", status:"done", sessionId:"opencode:inventory",
    completedFeedback:scene === "mini-source"
      ? {id:55, fileName:"新刊の在庫.csv", comparison:"same", unresolvedRead:true, basis:{line:6,version:"neither"}}
      : {id:55, fileName:"新刊の在庫.csv", comparison:"changed", firstDifference:17},
  });
  s.tasks = [worker, s.tasks.find(t => t.id === 9)!];
}
if (["mini-running", "mini-quiet", "mini-await", "finished-draft"].includes(scene)) {
  s.approvals = [];
  const worker = s.tasks.find(t => t.id === 13)!;
  s.tasks = [worker];
  worker.sessionId = "codex:bookstore";
  if (scene === "mini-quiet" || scene === "mini-await") {
    worker.quietSince = new Date(Date.now() - 12 * 60000).toISOString();
    worker.updatedAt = worker.quietSince;
    if (scene === "mini-await") worker.awaitingReplies = 1;
    else worker.instructionQueue = [{id:54,kind:"pending_instruction"}];
  }
}
if (paired) s.approvals = [];
if (scene === "after-close") {
  const task = s.tasks.find(t => t.id === 13)!;
  s.tasks = [task];
  s.approvals = [];
  Object.assign(task, {
    status:"needs_you", statusLine:"予約で再開後に中断", activity:"", brief:null,
    sessionId:"codex:bookstore", interruptedOnce:true,
    needs:"予約で再開した作業がアプリの終了で中断しました。1回限りのため、自動では再開しません。",
  });
}
if (reopenedLimit) {
  s.engine.rateLimitUtilization = null;
  delete s.engine.resumeAtLimit;
  s.engine.resumeAtLimitUnknown = false;
  if (scene === "limit-reopened") {
    const reset = new Date(Date.now() + 120 * 60000);
    reset.setSeconds(0, 0);
    s.tasks[0].resumeLimitAt = reset.getTime() / 1000;
    document.body.dataset.reset = formatTime(reset.toISOString());
  } else {
    s.tasks[0].resumeLimitAtUnknown = true;
  }
}
if (scene === "limit-reset" || scene === "limit-unknown") {
  s.engine.rateLimitUtilization = 1;
  const later = new Date();
  later.setDate(later.getDate() + 1);
  later.setHours(0, 25, 0, 0);
  s.engine.rateLimitExpiresAt = later.getTime() / 1000;
  if (scene === "limit-reset") s.engine.resumeAtLimit = s.engine.rateLimitExpiresAt;
  else s.engine.resumeAtLimitUnknown = true;
}
const isolated = scene.startsWith("workspace-") ? demoWorkspaceTicket() : null;
if (isolated) {
  const { ticket, workspace } = isolated;
  s.tasks = [ticket, s.tasks.find(t => t.id === 16)!];
  s.settings.autopilot = false;
  s.approvals = [];
  s.chat = [];
  if (scene === "workspace-detected" || scene === "workspace-missing") {
    const missing = scene === "workspace-missing";
    workspace.state = missing ? "missing" : "detected";
    workspace.root = "D:/books/店舗在庫/返品処理の見直しと入荷数の再集計/stock-checkout-for-online-and-store-orders-45";
    Object.assign(ticket, { status:missing ? "blocked" : "running", sessionId:"codex:books-45",
      blocker:missing ? "手動で停止しました" : null, statusLine:missing ? "手動で停止しました" : "返品の在庫数を照合中" });
  }
}
if (scene === "diff" || scene === "diff-refresh" || scene === "diff-demo") s.approvals = [];
const client = createMockClient(s, mini ? "mini" : "full");
if (!scene) Object.defineProperty(window, "boardMoves", {
  get: () => client.calls.filter(c => c.method === "moveTask").map(c => c.args),
});
if (scene === "reserve-workspace") {
  const { workspace } = demoWorkspaceTicket();
  let restored = false;
  window.addEventListener("restore-workspace", () => { restored = true; });
  client.getTaskWorkspace = async taskId => ({
    ...workspace, taskId, state:restored ? "ready" : "missing", updatedAt:s.tasks[0].updatedAt,
    root:"D:/books/worktrees/ticket-13", branch:"belph/ticket-13",
  });
}
if (scene === "diff-refresh") {
  const read = client.getTaskDiff.bind(client);
  let revised = false;
  window.addEventListener("change-review-line", () => { revised = true; });
  client.getTaskDiff = async id => {
    const diff = await read(id);
    if (id === 12) {
      const file = diff.files[0];
      if (revised) {
        file.hunks[0].lines[5].text = "  return paid && notShipped;";
        diff.reviewVersion = "bc".repeat(32);
      }
      for (let i = 1; i <= 16; i++) {
        const n = 50 * i;
        file.hunks.push({ header: `@@ -${n},1 +${n+2},1 @@`, oldStart:n, oldLines:1, newStart:n+2, newLines:1,
          lines:[{kind:"del", oldLine:n, newLine:null, text:`  const window${i} = 30;`},
            {kind:"add", oldLine:null, newLine:n+2, text:`  const window${i} = policy.days;`}] });
      }
      file.additions += 16; file.deletions += 16;
      diff.additions += 16; diff.deletions += 16;
    }
    return diff;
  };
}
if (scene === "diff" || scene === "diff-demo") {
  const send = client.messageTask.bind(client);
  const attempts: Parameters<typeof send>[] = [];
  window.addEventListener("accept-review", () => {
    const last = attempts[attempts.length - 1];
    if (last) client.acceptInstruction(last[0], last[1]);
  });
  client.messageTask = async (...args) => {
    if (scene === "diff-demo") {
      await send(...args);
      if (args[5]) setTimeout(() => client.acceptInstruction(args[0], args[1]), 2400);
      return;
    }
    attempts.push(args);
    if (attempts.length === 1) throw new Error("実行役に接続できませんでした。");
    // 再試行の応答前に、同じ位置を続けて押す。
    await new Promise<void>(done => window.addEventListener("deliver-review", () => done(), { once:true }));
    await send(...args);
  };
  Object.defineProperty(window, "reviewCalls", { get: () => ({
    attempts, calls:client.calls.filter(c => c.method === "messageTask"),
  }) });
}
if (scene === "pstack-rules") {
  const catalog = client.checkPstack;
  client.checkPstack = async () => {
    const current = await catalog();
    return { ...current, version: "0.15.51", guides: [...current.guides,
      { name: "no-prose", when: "開発規約の監査を依頼されたときだけ、指定範囲の規則を型や自動検査で守れるか調べる" }] };
  };
}
if (isolated) {
  const { ticket, workspace } = isolated;
  client.workspaces.set(ticket.id, workspace);
  let attempts = 0;
  const start = client.startTicket.bind(client);
  client.startTicket = async (...args) => {
    if (++attempts === 1 && scene === "workspace-error" && args[3]) {
      client.workspaces.set(ticket.id, { ...workspace, state:"ready" });
      throw new Error("作業場所は作成済みです。実行役に接続できませんでした。");
    }
    await start(...args);
  };
  Object.defineProperty(window, "workspaceActions", { get: () => ({
    attempts, calls:client.calls.filter(c => c.method === "startTicket" || c.method === "messageTask"),
  }) });
}
if (gitScene) {
  const history = client.getTaskEvents;
  client.getTaskEvents = async taskId => (await history(taskId)).map(event =>
    taskId === 13 && event.id === 3 ? { ...event, text:"返品時の在庫更新処理を特定" } : event);
  const decide = client.decideApproval.bind(client);
  client.decideApproval = async (...args) => {
    await decide(...args);
    if (scene === "git-worktree" && args[0] === "git-create" && args[1]) {
      client.requestApproval(worktreeRequest("verify"));
    } else {
      const tasks = structuredClone(s.tasks);
      const t = tasks.find(t => t.id === 13)!;
      Object.assign(t, { status:"running", needs:null, statusLine:args[1] ? "作業場所を確認中" : "却下を受けて手順を見直し中",
        statusDigest:undefined, statusChanges:undefined, updatedAt:new Date().toISOString() });
      client.emit("tasks-changed", tasks);
    }
  };
  Object.defineProperty(window, "gitDecisions", { get: () => client.calls.filter(c => c.method === "decideApproval") });
}
if (["shared-reset", "shared-updates", "one-notice"].includes(scene)) {
  // クリックの重複は、結果の見た目だけでは検出できない。
  Object.defineProperty(window, "reservationActions", { get: () => ({
    reset:s.engine.resumeAtLimit,
    notices:client.calls.filter(c => c.method === "acknowledgeChanges"),
    calls:client.calls.filter(c => ["scheduleResumeOnce", "scheduleResumesOnce", "cancelResumeOnce", "messageTask", "stopTask", "updateSettings"].includes(c.method)),
  }) });
}
if (scene === "review-reported") client.checks.gates.find(g => g.taskId === 31)!.head = "4f2a9c1".padEnd(40, "e");
if (scene === "followup") {
  window.addEventListener("worker-question", () => {
    const task = s.tasks.find(t => t.id === 13)!;
    const updatedAt = new Date().toISOString();
    Object.assign(task, {
      status:"needs_you", updatedAt, activity:"", statusLine:"集計方法の確認",
      needs:"週報に予約分の入荷予定日を表示しますか？",
      brief:{
        reportedAt:updatedAt, evidence:"予約の4件はまだ発送されていません。", nextStep:null,
        choices:[
          {label:"入荷予定日を表示",recommended:true,consequence:"予約した書籍の入荷時期が分かります。"},
          {label:"予定日は載せない",recommended:false,consequence:"出荷済みの注文だけを報告します。"},
        ],
      },
    });
    client.emit("tasks-changed", structuredClone(s.tasks));
  }, { once:true });
}
if (scene === "finding" || scene === "finding-question") {
  const task = s.tasks[0];
  const at = task.updatedAt;
  client.getTaskEvents = async taskId => [dismissed, ...(task.improvementFinding?.selected ? [chosen] : [])]
    .map(item => ({taskId, id:item.id, kind:item.selected ? "improvement_selected" : "improvement_ruled_out", at,
      text:item.candidate + "\n" + item.evidence }));
  window.addEventListener("candidate-chosen", () => {
    const updatedAt = new Date().toISOString();
    Object.assign(task, {
      statusLine:"返金予定日の表示を検証中", improvementFinding:chosen, updatedAt,
      brief:{ reportedAt:updatedAt, choices:[], evidence:chosen.evidence, nextStep:"カード払いと振込で表示を確認します。" },
    });
    client.emit("tasks-changed", structuredClone(s.tasks));
  }, {once:true});
}
if (scene === "finished-draft" || scene === "reply-excerpt") {
  window.addEventListener("report-arrived", () => {
    const task = s.tasks.find(t => t.id === 13)!;
    Object.assign(task, {
      status:"done", result:answer, statusLine:"集計が終わりました", activity:"", updatedAt:new Date().toISOString(),
    });
    client.emit("tasks-changed", structuredClone(s.tasks));
  }, {once:true});
}
if (scene === "quiet-worker") {
  const history = client.getTaskEvents;
  const start = s.tasks[0].quietSince!;
  client.getTaskEvents = async taskId => (await history(taskId)).map(e =>
    e.kind === "note" || e.kind === "progress" ? {...e,at:start} : e);
}
if (scene === "mini-delivery") {
  client.getTaskEvents = async taskId => [
    { id:54, taskId, kind:"missed_instruction", text:"予約の件数も教えてください。", at:s.tasks[0].updatedAt },
    { id:55, taskId, kind:"uncertain_instruction", text:"出荷前の注文は集計から外してください。", at:s.tasks[0].updatedAt },
  ];
}
if (scene === "lost-feedback") {
  client.getTaskEvents = async taskId => [{
    id:54, taskId, kind:"missed_instruction", isApprovalFeedback:true,
    text:"出荷の確定を見送り、注文数だけ報告してください。", at:s.tasks[0].updatedAt,
  }];
}
if (scene === "read-flow" || scene === "read-return") {
  let requestNo = 0;
  const read = s.approvals[0];
  if (scene === "read-return") Object.defineProperty(window, "readHistory", {
    get: () => client.calls.filter(c => c.method === "decideApproval").map(c => c.args),
  });
  if (scene === "read-return") {
    const deliver = async (confirmation?: "unknown") => {
      const ticket = (await client.getSnapshot()).tasks.find(t => t.id === 18);
      const next = ticket?.instructionQueue?.[0];
      if (next) client.acceptInstruction(18, next.id, confirmation);
    };
    window.addEventListener("relay-feedback", () => void deliver());
    window.addEventListener("unconfirmed-feedback", () => void deliver("unknown"));
    for (const scenario of ["same", "changed", "unknown", "reread", "stale", "unconfirmed"] as const) {
      const comparison = scenario === "reread" || scenario === "stale" ? "changed" : scenario === "unconfirmed" ? "same" : scenario;
      window.addEventListener("inventory-" + scenario, () => client.reportResult(18, "在庫表より実在庫が3冊少ない", {
        evidence: "返品分の3冊が在庫表に残っています。", nextStep: null, choices: [], reportedAt: new Date().toISOString(),
        verification: [{ method: "在庫表の照合", observation: "在庫表は変更せず、入荷と返品の記録を照らし合わせました。", outcome: "passed" }],
      }, comparison === "unknown" ? undefined : comparison, 17,
      scenario === "reread" ? {basis:{version:"report",line:17,rechecked:true}}
        : scenario === "stale" ? {basis:{version:"denial",line:6},unresolvedRead:true}
        : scenario === "unconfirmed" ? {unresolvedRead:true} : undefined));
    }
    window.addEventListener("inventory-progress", () => client.reportProgress(18, "差のある3冊を確認中"));
  }
  const decide = client.decideApproval.bind(client);
  let previous: typeof declinedEdit | undefined;
  client.decideApproval = async (id, allow, message, repeatRead, compareReadId) => {
    await decide(id, allow, message, repeatRead, compareReadId);
    if (id.startsWith("edit-") && !allow) previous = { ...declinedEdit, feedback:message ?? "" };
  };
  window.addEventListener("reread-file", () => {
    const data = read.input as { belphApproval: object };
    client.requestApproval({ ...read, id: "repeat-" + (++requestNo),
      input: { ...data, belphApproval: { ...data.belphApproval, previous } } });
  });
  window.addEventListener("edit-file", () => {
    const data = read.input as { rawInput: { filepath: string }; belphWorkspace: unknown };
    const id = "edit-" + (++requestNo);
    client.requestApproval({ ...read, id,
      input: { toolCallId: id, rawInput: data.rawInput, belphWorkspace: data.belphWorkspace, kind:"other", status:"pending",
        title: (data.rawInput as {parentDir?:string}).parentDir, locations:[{path:data.rawInput.filepath}],
        belphApproval: { source:"opencode", action:"file", intent:"edit", plannedReason, target:data.rawInput.filepath, prior: { allowed:1, denied:0 } } },
    });
  });
}
if (scene === "read-failure") {
  const revoke = client.revokeRead.bind(client);
  let fail = true;
  client.revokeRead = async (id, grant) => {
    if (fail) { fail = false; throw new Error("実行役から応答がありません"); }
    return revoke(id, grant);
  };
}
if (scene === "reply-stop") {
  const snapshot = client.getSnapshot;
  let paused = false;
  client.getSnapshot = async () => {
    const data = await snapshot();
    if (!paused) Object.assign(data.tasks[0], {status:"running", needs:null, statusLine:"出荷記録と照合中"});
    return data;
  };
  window.addEventListener("stop-worker", () => {
    paused = true;
    client.emit("tasks-changed", structuredClone(s.tasks));
  }, {once:true});
}
if (scene === "reserve-expired") {
  const task = s.tasks[0];
  client.getTaskEvents = async taskId => [
    {id:44, taskId, kind:"resume_expired", at:task.updatedAt, text:"再開の予約期限を過ぎたため、実行しませんでした"},
  ];
}
if (dueReservation || reopenedLimit || scene === "reserve" || scene === "limit-reset" || scene === "limit-unknown" || scene === "reservation-receipt") {
  const { answerId, at, answer, question } = s.tasks[0].latestDecision!;
  client.getTaskEvents = async taskId => [
    {id:answerId, taskId, kind:"note", at, text:"自分: " + answer, answeredQuestion:question},
    ...(scene !== "reservation-receipt" ? [] : [
      {id:42,taskId,kind:"instruction",at,text:"発送日の内訳もください。",awaitingReply:true},
    ]),
    {id:43, taskId, kind:"error", at:s.tasks[0].updatedAt, text:"HTTP 429 Too Many Requests"},
  ];
}
if (scene === "reply-stop" || scene === "returning" || scene === "followup" || scene === "reply-excerpt") {
  const history = client.getTaskEvents;
  client.getTaskEvents = async taskId => {
    const at = s.tasks.find(t => t.id === taskId)!.updatedAt;
    if (taskId === 13) return [
      {id:51, taskId, kind:"instruction", at, text:"予約を除くと出荷は何件ですか？",replyEventId:52},
      {id:52, taskId, kind:"worker_reply", at, text:answer},
      ...(await history(taskId)).filter(e => e.kind === "pending_instruction"),
    ];
    if (taskId === 15) return [
      {id:49, taskId, kind:"missed_instruction", at, text:"回答が届いたら、新しい条件で見積もってください。"},
      ...(await history(taskId)).filter(e => e.kind === "note" && e.text.startsWith("自分: ")),
    ];
    return history(taskId);
  };
}
if (["throttled","retry","retry-off"].includes(scene)) {
  const history = client.getTaskEvents;
  client.getTaskEvents = async taskId => [
    { id:1, taskId, kind:"note", at:s.tasks[0].updatedAt, text:"自分: 予約注文は除外してください" },
    { id:2, taskId, kind:"error", at:s.tasks[0].updatedAt, text:"HTTP 429 Too Many Requests" },
    ...(await history(taskId)).filter(e => e.id > 3),
  ];
}
if (scene === "workflow-draft") {
  window.addEventListener("workflow-revised", () => {
    client.emit("workflow-changed", { ...s.workflow, nodes:s.workflow.nodes.map(node =>
      node.id === "collect" ? {...node, title:"注文を収集"} : node) });
  }, { once:true });
}
if (scene === "flow") {
  const { earlier, done, worker, incoming } = sampleRuns();
  client.runs.push(worker, done, ...earlier);
  window.addEventListener("run-arrives", () => {
    client.runs.unshift(incoming);
    client.emit("automation-run", { run: incoming, removed: null });
  }, { once: true });
}
client.resizeMini = async (width, height) => {
  document.body.dataset.size = JSON.stringify({ width, height });
};
const root = createRoot(document.getElementById("root")!);
const change = client.setMode;
client.setMode = async (mode, taskId) => {
  render(mode === "mini");
  await change(mode, taskId);
};
function render(small: boolean) {
  document.body.classList.toggle("mode-mini", small);
  document.body.classList.toggle("mode-full", !small);
  // ネイティブと同じくフル表示は隠すだけ。別の仕事の入力を残したまま小窓を操作する。
  root.render(<StrictMode>
    <div hidden={small} style={{height:"100%"}}><FullApp client={client} /></div>
    {small && <MiniApp client={client} />}
  </StrictMode>);
}
render(mini);
