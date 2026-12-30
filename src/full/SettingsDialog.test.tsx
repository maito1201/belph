import { cleanup, render, screen, waitFor } from "@testing-library/react";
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
  expect(toggle).toHaveAccessibleDescription(/検証の成功.*トークン消費/);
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
