// Vite の製品ビルドとは別の入口。実ユーザーの設定、タスク、エージェントを参照しない。
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createMockClient, demoFactoryTasks, demoFirstRun, demoSnapshot } from "../../src/api/mockClient";
import { playDemoEngine } from "../../src/api/demoRuns";
import FullApp from "../../src/full/FullApp";
import MiniApp from "../../src/mini/MiniApp";
import "../../src/styles/tokens.css";

const scene = location.search.slice(1);
const mini = scene.startsWith("mini");
const data = demoSnapshot();
data.tasks.push(...demoFactoryTasks());
const s = scene.startsWith("setup") ? demoFirstRun(data) : data;
if (scene.startsWith("setup")) s.settings.onboardingChapter = Number(scene.slice(5));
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
}
if (scene === "mini-question" || scene === "mini-idle") s.approvals = [];
if (scene === "mini-idle") s.tasks = [];
const client = createMockClient(s, mini ? "mini" : "full");
if (scene === "flow") playDemoEngine(client);
if (mini) client.resizeMini = async (width, height) => {
  document.body.dataset.size = JSON.stringify({ width, height });
};
document.body.classList.add(mini ? "mode-mini" : "mode-full");
createRoot(document.getElementById("root")!).render(
  <StrictMode>{mini ? <MiniApp client={client} /> : <FullApp client={client} />}</StrictMode>,
);
