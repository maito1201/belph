import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoSnapshot } from "../api/mockClient";
import SettingsDialog from "./SettingsDialog";

afterEach(cleanup);

function openSettings(enabled: boolean, failure?: string) {
  const snapshot = demoSnapshot();
  snapshot.settings.pstack = enabled;
  snapshot.settings.agentProvider = "codex";
  const client = createMockClient(snapshot, "full");
  const check = vi.spyOn(client, "checkPstack");
  if (failure) check.mockRejectedValueOnce(failure);
  const update = vi.spyOn(client, "updateSettings");
  render(<SettingsDialog settings={snapshot.settings} client={client} onClose={() => {}} />);
  const toggle = screen.getByRole("switch", { name: "pstack を使う" });
  return { check, update, toggle, user: userEvent.setup() };
}

it("pstack の初期表示は利用条件を優先し、必要なときだけ手順と取得方法を表示する", async () => {
  const { toggle, user } = openSettings(false);
  expect(toggle).toBeDisabled();
  const details = await screen.findByText("手順と連携の詳細");
  expect(toggle).toBeEnabled();
  expect(toggle).toHaveAccessibleDescription(/実行役が検証の成功を1件以上報告.*トークン消費/);
  expect(screen.getByText("ketchup")).not.toBeVisible();
  await user.click(details);
  expect(screen.getByText("ketchup")).toBeVisible();
  expect(screen.getByText(/Codex は Belph 経由/)).toBeVisible();
  expect(screen.queryByText(/OpenCode は/)).toBeNull();
});

it("未導入なら切替を止め、復旧後にその場で再確認できる。再確認だけではオンにならない", async () => {
  const { toggle, user, update, check } = openSettings(false,
    "pstack が入っていないか無効です。`claude plugin install pstack@cursor-plugins` で入れるか、pstack のスイッチを OFF にしてください");
  await screen.findByText(/未導入か無効/);
  expect(toggle).toBeDisabled();
  expect(screen.queryByText(/オフにできます/)).toBeNull();
  await user.click(screen.getByText("プラグインの導入方法"));
  expect(screen.getByText("claude plugin install pstack@cursor-plugins")).toBeVisible();
  await user.click(screen.getByRole("button", { name: "再確認" }));
  await waitFor(() => expect(toggle).toBeEnabled());
  expect(check).toHaveBeenCalledTimes(2);
  expect(update).not.toHaveBeenCalled();
  expect(screen.queryByText("再確認")).toBeNull();
});

it("利用中に確認に失敗しても原因を表示してオフにできる", async () => {
  const { toggle, user, update } = openSettings(true, "手順を読めません。");
  expect(await screen.findByRole("alert")).toHaveTextContent("手順を読めません。");
  expect(screen.queryByText("プラグインの導入方法")).toBeNull();
  await user.click(toggle);
  expect(update).toHaveBeenCalledWith({ pstack: false });
});

it("オン・オフを切り替えても起動済みの指定は変わらず、指定中の仕事の記録へ移れる", async () => {
  const snapshot = demoSnapshot();
  const original = snapshot.tasks.find(t => t.id === 13)!;
  const active = { ...original, pstackActive: true };
  const tasks = [
    { ...active, id: 90, source: "pr_gate" },
    { ...active, id: 91, executor: "human" as const },
    { ...active, id: 92, status: "done" as const },
    { ...active, id: 93, status: "dropped" as const },
    { ...active, id: 94, status: "needs_you" as const, title: "集計範囲の確認" },
    { ...original, id: 95, title: "先月の注文の集計" },
    active,
  ];
  const onClose = vi.fn();
  const onOpenTask = vi.fn();
  const client = createMockClient(snapshot, "full");
  const user = userEvent.setup();
  const view = (pstack: boolean) => <SettingsDialog settings={{ ...snapshot.settings, pstack }}
    tasks={tasks} client={client} onClose={onClose} onOpenTask={onOpenTask} />;
  const { rerender } = render(view(true));
  const summary = await screen.findByText("pstack 指定で実行中 1件 · 次の着手・再開から対象 2件");
  expect(screen.getByText(active.title)).not.toBeVisible();
  await user.click(summary);
  expect(screen.getAllByRole("button", { name: /^#/ })).toHaveLength(3);
  expect(screen.getByRole("button", { name: /#94/ })).toHaveTextContent("次回から");
  expect(screen.getByRole("button", { name: /#95/ })).toHaveTextContent("次回から");
  rerender(view(false));
  expect(summary).toHaveTextContent(/^pstack 指定で実行中 1件$/);
  expect(screen.getAllByRole("button", { name: /^#/ })).toHaveLength(1);
  const current = screen.getByRole("button", { name: /#13/ });
  expect(current).toHaveTextContent("指定中");
  await user.click(current);
  expect(onOpenTask).toHaveBeenCalledWith(13);
  expect(onClose).toHaveBeenCalledOnce();
});

it("チケットの段階と新しい仕事の型を混同せず、未検出の手順を区別する", async () => {
  const s = demoSnapshot();
  const task = s.tasks.find(t => t.id === 9)!;
  const stage = s.settings.phaseRules.find(r => r.phase === "implementation")!;
  const reviewer = s.settings.phaseRules.find(r => r.phase === "review")!;
  task.plan = [
    { ...stage, label: "注文数の比較", pstackPlaybook: "playbook-feature" },
    { ...reviewer, pstackPlaybook: "playbook-ignored" },
  ];
  stage.pstackPlaybook = "playbook-bug-fix";
  const user = userEvent.setup();
  render(<SettingsDialog settings={s.settings} tasks={[task]} client={createMockClient(s, "full")}
    onClose={vi.fn()} onOpenTask={vi.fn()} />);
  await user.click(await screen.findByText("段階に指定あり・オフ 1件"));
  const row = screen.getByRole("button", { name: /#9/ });
  expect(row).toHaveTextContent("注文数の比較で指定 · playbook-feature");
  expect(row).not.toHaveTextContent("bug-fix");
  expect(row).not.toHaveTextContent("ignored");
  expect(screen.queryByText(/取得済み/)).toBeNull();
  await user.click(screen.getByText("手順と連携の詳細"));
  const assignment = screen.getByText("段階の型で指定した手順").closest("section")!;
  expect(within(assignment).getByText("実装")).toBeVisible();
  expect(assignment).toHaveTextContent("playbook-bug-fix · 未検出");
  expect(assignment).not.toHaveTextContent("playbook-feature");
});

it("プラグインが無効なら対象の仕事を要確認とし、Esc は背後のチケットまで閉じない", async () => {
  const s = demoSnapshot();
  s.settings.pstack = true;
  const client = createMockClient(s, "full");
  vi.spyOn(client, "checkPstack").mockRejectedValue("未導入です。`claude plugin install pstack@cursor-plugins`");
  const user = userEvent.setup();
  const onClose = vi.fn();
  const onDrawerKey = vi.fn();
  render(<SettingsDialog settings={s.settings} tasks={[s.tasks.find(t => t.id === 13)!]}
    client={client} onClose={onClose} onOpenTask={vi.fn()} />);
  expect(await screen.findByRole("alert")).toHaveTextContent("対象の実行役を起動できません");
  await user.click(screen.getByText("起動前に要確認 1件"));
  expect(screen.getByRole("button", { name: /#13/ })).toHaveTextContent("要確認");
  window.addEventListener("keydown", onDrawerKey);
  try {
    await user.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledOnce();
    expect(onDrawerKey).not.toHaveBeenCalled();
  } finally {
    window.removeEventListener("keydown", onDrawerKey);
  }
});

it("設定した仕事の型の適用時点と、選択肢に収まらないモデルの全文が読める", async () => {
  const s = demoSnapshot();
  s.settings.workProfile = "## 役割\nネット書店で注文を集計する";
  s.settings.agentProvider = "open_code";
  s.settings.openCodeModel = "example/orders-reporting-model-with-extended-context-for-daily-summaries";
  const client = createMockClient(s, "full");
  const onPersonalize = vi.fn();
  render(<SettingsDialog settings={s.settings} client={client} onClose={vi.fn()} onPersonalize={onPersonalize} />);
  const user = userEvent.setup();
  await screen.findByRole("option", { name: "一覧にないモデル" });
  const model = screen.getByRole("combobox", { name: "OpenCode のモデル" });
  expect(model).toHaveValue(s.settings.openCodeModel);
  expect(model).toHaveAccessibleDescription(s.settings.openCodeModel);
  expect(screen.getByText(s.settings.openCodeModel)).toBeVisible();
  const work = screen.getByRole("region", { name: "仕事の進め方" });
  expect(work).toHaveTextContent("実行役の新しい会話");
  expect(work).toHaveTextContent("これから立てる計画");
  await user.click(within(work).getByRole("button", { name: "設定する" }));
  expect(onPersonalize).toHaveBeenCalledOnce();
});
