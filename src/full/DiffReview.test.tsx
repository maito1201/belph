import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoSnapshot, demoTaskDiffFor } from "../api/mockClient";
import type { TaskDiff, TaskEvent } from "../api/types";
import DiffReview, { type DiffReviewProps } from "./DiffReview";
import { ReplyDrafts } from "./ReplyDrafts";
import { useTaskDiff } from "./useTaskDiff";

afterEach(cleanup);

const path = "src/orders/refund.ts";
const label = path + " の追加行（変更後 21行目）";
const note = "発送済みの返品期限も確認してください。";
const message = label + "\n" + note;
const anchor = { path, oldPath: null, kind: "add", line: 21 };
const initialTask = () => demoSnapshot().tasks.find(t => t.id === 12)!;
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const submit = () => button("実行役に1件を送る");
const previous = () => screen.getByRole("region", { name: "以前のコメント" });

function openReview() {
  const user = userEvent.setup();
  const task = initialTask();
  const diff = demoTaskDiffFor(task);
  const send = vi.fn<DiffReviewProps["send"]>().mockResolvedValue(undefined);
  const changes = { diff, loaded: true, loading: false, error: null, refresh: vi.fn() };
  const draw = (patch: Partial<DiffReviewProps> = {}, open = true) =>
    <ReplyDrafts tasks={[patch.task ?? task]} approvals={[]}>
      {open && <DiffReview task={task} changes={changes} canAsk awaitingApproval={false} events={[]}
        send={send} onClose={vi.fn()} {...patch} />}
    </ReplyDrafts>;
  const { rerender } = render(draw());
  const update = (patch: Partial<DiffReviewProps>, open = true) => rerender(draw(patch, open));
  const write = async () => {
    await user.click(button(label + "について実行役に質問"));
    fireEvent.change(screen.getByRole("textbox"), { target: { value: note } });
  };
  return { user, task, changes, send, update, write };
}

it.each(["会話", "作業場所"] as const)("%sだけが変わっても、元のコメントを新しい宛先に自動で移さない", async what => {
  const { task, changes, user, send, update, write } = openReview();
  await write();
  update({ task: { ...task, statusLine: "注文の取消処理を確認中" } });
  expect(submit()).toBeEnabled();
  update(what === "会話" ? { task: { ...task, sessionId: "codex:book-returns" } }
    : { changes: { ...changes, diff: { ...changes.diff, repoRoot: "D:/books/worktrees/refund" } } });
  expect(previous()).toHaveTextContent(note);
  expect(screen.queryByRole("textbox")).toBeNull();
  expect(submit()).toBeDisabled();
  await user.click(submit());
  expect(send).not.toHaveBeenCalled();
});

it("同じチケット・会話でも停止後の別実行には、明示的に行を選び直してから送る", async () => {
  const { task, changes, user, send, update, write } = openReview();
  await write();
  const stopped = { ...task, status: "blocked" as const, activeRun: undefined };
  update({ task: stopped, canAsk: false, changes: { ...changes, diff: { ...changes.diff, live: false } } });
  expect(previous()).toHaveTextContent(note);
  expect(screen.queryByRole("button", { name: /実行役に.*件を送る/ })).toBeNull();
  update({ task: stopped }, false);
  update({ task: { ...task, activeRun: 92 } });
  expect(submit()).toBeDisabled();
  await user.click(button("行を選び直す"));
  await user.click(button(label + "に移動"));
  expect(screen.getByRole("textbox")).toHaveValue(note);
  expect(send).not.toHaveBeenCalled();
  await user.click(submit());
  expect(send).toHaveBeenCalledExactlyOnceWith(message, { version: changes.diff.reviewVersion, lines: [anchor] });
});

it("入力後に承認待ちになれば操作を止め、承認後も本人が送るまで書きかけを保つ", async () => {
  const { user, send, update, write } = openReview();
  await write();
  await user.keyboard("{Escape}");
  update({ awaitingApproval: true, canAsk: false });
  expect(button(note)).toBeDisabled();
  expect(submit()).toBeDisabled();
  await user.click(submit());
  update({});
  expect(button(note)).toBeEnabled();
  expect(submit()).toBeEnabled();
  expect(send).not.toHaveBeenCalled();
});

it("再読込中の送信を止め、遅れて届いた古い差分で新しい行や照合用の版を上書きしない", async () => {
  const client = createMockClient();
  const task = initialTask();
  const diff = demoTaskDiffFor(task);
  const user = userEvent.setup();
  const send = vi.fn<DiffReviewProps["send"]>().mockResolvedValue(undefined);
  function Loaded({ version }: { version: string }) {
    const changes = useTaskDiff(client, task.id, version);
    return <ReplyDrafts tasks={[task]} approvals={[]}>
      <DiffReview task={task} changes={changes} events={[]} awaitingApproval={false} canAsk send={send} onClose={vi.fn()} />
    </ReplyDrafts>;
  }
  const { rerender } = render(<Loaded version="1" />);
  await user.click(await screen.findByRole("button", { name: label + "について実行役に質問" }));
  await user.type(screen.getByRole("textbox"), note);
  let finish!: (value: TaskDiff) => void;
  const version = "ab".repeat(32);
  vi.spyOn(client, "getTaskDiff").mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...diff, reviewVersion: version });
  await user.click(button("差分を読み直す"));
  expect(submit()).toBeDisabled();
  await user.click(submit());
  expect(send).not.toHaveBeenCalled();
  rerender(<Loaded version="2" />);
  await screen.findByRole("button", { name: "差分を読み直す" });
  await act(async () => finish({ ...diff, state: "empty", files: [] }));
  expect(submit()).toBeEnabled();
  await user.click(submit());
  expect(send).toHaveBeenCalledExactlyOnceWith(message, { version, lines: [anchor] });
});

it("実行中の承認で実行番号が消えても別実行扱いせず、判断後に戻れる", async () => {
  const { task, changes, update, write } = openReview();
  await write();
  update({ awaitingApproval: true, canAsk: false, task: { ...task, status: "needs_you", activeRun: undefined },
    changes: { ...changes, diff: { ...changes.diff, reviewVersion: null } } });
  expect(previous()).toHaveTextContent("承認待ちのため送信できません");
  expect(previous()).toHaveTextContent(note);
  expect(screen.queryByRole("button", { name: /実行役に.*件を送る/ })).toBeNull();
  update({});
  expect(submit()).toBeEnabled();
});

it("同じ行番号でもコードが違えば退避し、移動先に既にある別のコメントを上書きしない", async () => {
  const { changes, user, send, update, write } = openReview();
  await write();
  const diff = structuredClone(changes.diff);
  diff.reviewVersion = "cd".repeat(32);
  diff.files[0].hunks[0].lines.find(l => l.newLine === 21)!.text = "  return paid && notShipped;";
  update({ changes: { ...changes, diff } });
  expect(previous()).toHaveTextContent(label);
  expect(previous()).toHaveTextContent(note);
  expect(submit()).toBeDisabled();
  await user.click(button(/追加行（変更後 20行目）について実行役に質問/));
  await user.type(screen.getByRole("textbox"), "未発送の判定根拠は？");
  await user.keyboard("{Escape}");
  await user.click(button("行を選び直す"));
  expect(button(/追加行（変更後 20行目）に移動/)).toBeDisabled();
  await user.click(button(/削除行（変更前 19行目）に移動/));
  expect(screen.getByRole("textbox")).toHaveValue(note);
  await user.click(button("実行役に2件を送る"));
  expect(send).toHaveBeenCalledExactlyOnceWith(
    path + " の削除行（変更前 19行目）\n" + note + "\n\n" + path + " の追加行（変更後 20行目）\n未発送の判定根拠は？",
    { version: diff.reviewVersion, lines: [{ ...anchor, kind: "del", line: 19 }, { ...anchor, line: 20 }] },
  );
});

it("対象位置と改行を含む4000文字まで送れる。絵文字を2文字と数えず、超過分を黙って削らない", async () => {
  const { changes, send, user, write } = openReview();
  await write();
  const body = "📚".repeat(4000 - Array.from(label + "\n").length);
  const field = screen.getByRole("textbox");
  fireEvent.change(field, { target: { value: body + "本" } });
  expect(field).toHaveValue(body + "本");
  expect(screen.getByRole("alert")).toHaveTextContent("1文字超過");
  expect(submit()).toBeDisabled();
  await user.click(submit());
  expect(send).not.toHaveBeenCalled();
  fireEvent.change(field, { target: { value: body } });
  expect(submit()).toBeEnabled();
  await user.click(submit());
  expect(send).toHaveBeenCalledExactlyOnceWith(label + "\n" + body, { version: changes.diff.reviewVersion, lines: [anchor] });
});

it("過去の同文を受信の根拠にせず、送信後に行が消えても本人が確認するまで本文と状態を残す", async () => {
  const { task, changes, user, send, update, write } = openReview();
  const old: TaskEvent = { id: 15, taskId: task.id, at: task.updatedAt, kind: "instruction", text: message };
  update({ events: [old] });
  await write();
  await user.click(submit());
  expect(screen.queryByText("送信済み")).toBeNull();
  const pending = { ...old, id: 16, kind: "pending_instruction" };
  update({ events: [old, pending] });
  expect(screen.getByText("送信待ち")).toBeVisible();
  expect(screen.queryByText("確認済みにする")).toBeNull();
  const removed = { ...changes, diff: { ...changes.diff, state: "empty" as const, files: [], additions: 0, deletions: 0 } };
  update({ changes: removed, events: [old, pending] }, false);
  update({ changes: removed, events: [old, pending] });
  await user.click(within(previous()).getByText(/以前の行へのコメント/));
  expect(within(previous()).getByText(note)).toBeVisible();
  expect(previous()).toHaveTextContent(label);
  expect(previous()).toHaveTextContent("送信待ち");
  update({ changes: removed, events: [old, { ...pending, kind: "instruction" }] });
  expect(within(previous()).getByText("送信済み")).toBeVisible();
  await user.click(button("確認済みにする"));
  expect(screen.queryByText(note)).toBeNull();
  update({});
  expect(screen.queryByText(note)).toBeNull();
  expect(send).toHaveBeenCalledTimes(1);
});
