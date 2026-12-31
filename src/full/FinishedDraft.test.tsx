import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoSnapshot } from "../api/mockClient";
import FullApp from "./FullApp";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const text = "除外した4件の内訳は？";
const chat = () => screen.getByRole("textbox", { name: "アシスタントへのメッセージ" });
const reply = () => screen.getByRole("textbox", { name: "担当へのメッセージ" });
const finished = () => screen.queryByRole("region", { name: "実行役への下書き" });
const button = (name: string) => screen.getByRole("button", { name });

async function setup(workerReply = "予約4件を除いて38件出荷しました") {
  const s = demoSnapshot();
  s.approvals = [];
  s.tasks = s.tasks.filter(t => t.id === 13 || t.id === 9);
  const worker = s.tasks.find(t => t.id === 13)!;
  worker.sessionId = "opencode:orders";
  const client = createMockClient(s, "full");
  client.getTaskEvents = async taskId => taskId === 13 ? [
    { id: 52, taskId, kind: "worker_reply", at: worker.updatedAt, text: workerReply },
  ] : [];
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  const open = async (id = 13) => user.click(await screen.findByRole("button", { name: new RegExp(`^#${id} `) }));
  const consult = async (id: number) => {
    await open(id);
    await user.click(screen.getByLabelText("チケットの操作"));
    await user.click(button("アシスタントに相談"));
  };
  const complete = () => act(async () => { await client.completeTask(13); });
  return { client, user, open, consult, complete };
}

async function selectExcerpt() {
  const excerpt = "店頭分は3件\n配送分は1件";
  const response = "予約の内訳です。\n" + excerpt + "\n計38件を出荷しました。";
  const state = await setup(response);
  await state.open();
  const node = (await screen.findByText(response.replace(/\n/g, " "))).firstChild!;
  const range = document.createRange();
  const offset = response.indexOf(excerpt);
  range.setStart(node, offset);
  range.setEnd(node, offset + excerpt.length);
  // jsdom にないレイアウトの寸法だけ補い、選択と引用には実際の DOM と操作を使う。
  Object.defineProperty(range, "getClientRects", { value: () => [new DOMRect(0, 40, 180, 22)] });
  vi.spyOn(node.parentElement!.closest(".drawer-body")!, "getBoundingClientRect")
    .mockReturnValue(new DOMRect(0, 20, 400, 500));
  document.getSelection()!.removeAllRanges();
  document.getSelection()!.addRange(range);
  fireEvent(document, new Event("selectionchange"));
  await state.user.click(button("選択箇所に返信"));
  expect(screen.getByLabelText("返信先")).toHaveTextContent("店頭分は3件 配送分は1件");
  return state;
}

it.each(["完了", "取り下げ", "送信失敗"])("%s時、明示した範囲とその返答番号だけを相談用の本文に添える", async outcome => {
  const { user, client, complete } = await selectExcerpt();
  const question = "この内訳の根拠は？";
  const expected = question + "\n\n実行役の返答 52 からの引用\n> 店頭分は3件\n> 配送分は1件";
  await user.type(reply(), question);
  const send = vi.spyOn(client, "messageTask");
  let reject!: (error: Error) => void;
  if (outcome === "送信失敗") {
    send.mockReturnValueOnce(new Promise<void>((_, fail) => { reject = fail; }));
    await user.click(button("返信する"));
    expect(send.mock.calls[0][2]).toMatchObject({ quotedReplyId: 52 });
  }
  if (outcome === "取り下げ") {
    const { tasks } = await client.getSnapshot();
    tasks.find(t => t.id === 13)!.status = "dropped";
    act(() => client.emit("tasks-changed", tasks));
  } else {
    await complete();
  }
  if (outcome === "送信失敗") {
    expect(finished()).toBeNull();
    vi.spyOn(console, "error").mockImplementation(() => {});
    await act(async () => reject(new Error("実行が終了しました")));
  }
  expect(finished()).toHaveTextContent(question);
  expect(finished()).toHaveTextContent("実行役の返答 52 からの引用");
  await user.click(button("アシスタントの相談欄に移す"));
  expect(chat()).toHaveAccessibleDescription(/^#13 /);
  expect(chat()).toHaveValue(expected);
  expect(send).toHaveBeenCalledTimes(outcome === "送信失敗" ? 1 : 0);
  expect(client.calls.filter(c => c.method === "sendChat")).toEqual([]);
});

it("選択だけで本文を入力していない場合は、終了後に下書きを作らない", async () => {
  const { complete } = await selectExcerpt();
  await complete();
  expect(finished()).toBeNull();
});

it("入力中に完了したら、引用先を除く本文だけを同じ仕事の相談欄に移せる", async () => {
  const { user, client, open, complete } = await setup();
  await open();
  await user.click(await screen.findByRole("button", { name: /^この返答に返信/ }));
  await user.type(reply(), text);
  await complete();
  expect(finished()).toHaveTextContent(text);
  expect(screen.queryByRole("textbox", { name: "担当へのメッセージ" })).toBeNull();
  await user.click(button("アシスタントの相談欄に移す"));
  expect(chat()).toHaveAccessibleDescription(/^#13 /);
  expect(chat()).toHaveValue(text);
  expect(chat()).toHaveFocus();
  await open();
  expect(finished()).toBeNull();
  expect(client.calls.filter(c => ["messageTask", "sendChat"].includes(c.method))).toEqual([]);
});

it("同じ仕事に書きかけの相談があれば末尾に一度だけ足し、別件の相談は変更しない", async () => {
  const { user, client, open, consult, complete } = await setup();
  await consult(13);
  await user.type(chat(), "出荷数の根拠は？");
  await consult(9);
  await user.type(chat(), "返品のテストは？");
  await open();
  await user.type(reply(), text);
  await complete();
  await user.keyboard("{Escape}");
  expect(chat()).toHaveAccessibleDescription(/^#9 /);
  expect(chat()).toHaveValue("返品のテストは？");
  await open();
  await user.click(button("相談欄の末尾に追加"));
  expect(chat()).toHaveAccessibleDescription(/^#13 /);
  expect(chat()).toHaveValue("出荷数の根拠は？\n" + text);
  await consult(9);
  expect(chat()).toHaveValue("返品のテストは？");
  await consult(13);
  expect(chat()).toHaveValue("出荷数の根拠は？\n" + text);
  expect(client.calls.filter(c => ["messageTask", "sendChat"].includes(c.method))).toEqual([]);
});

it("取りやめ後の破棄は中止でき、確認まで進めたときだけ下書きを消す", async () => {
  const { user, client, open } = await setup();
  await open();
  await user.type(reply(), text);
  const { tasks } = await client.getSnapshot();
  tasks.find(t => t.id === 13)!.status = "dropped";
  act(() => client.emit("tasks-changed", tasks));
  expect(screen.queryByRole("button", { name: "下書きを破棄" })).toBeNull();
  await user.click(button("破棄…"));
  expect(finished()).toHaveTextContent(text);
  await user.click(button("残す"));
  expect(finished()).toHaveTextContent(text);
  await user.click(button("破棄…"));
  await user.click(button("下書きを破棄"));
  expect(finished()).toBeNull();
  expect(screen.getByRole("heading", { name: "週次レポートの下書き" })).toHaveFocus();
  await user.keyboard("{Escape}");
  await open();
  expect(finished()).toBeNull();
  expect(client.calls.filter(c => ["messageTask", "sendChat"].includes(c.method))).toEqual([]);
});

it.each(["成功", "失敗"])("追加指示の送信中に完了し、後から送信が%sした場合の下書き", async outcome => {
  const { user, client, open, complete } = await setup();
  let accept!: () => void;
  let reject!: (error: Error) => void;
  const response = new Promise<void>((resolve, fail) => { accept = resolve; reject = fail; });
  const send = vi.spyOn(client, "messageTask").mockReturnValueOnce(response);
  await open();
  await user.type(reply(), text);
  await user.click(button("追加指示を送る"));
  expect(reply()).toBeDisabled();
  await complete();
  expect(finished()).toBeNull();
  if (outcome === "失敗") {
    vi.spyOn(console, "error").mockImplementation(() => {});
    await act(async () => reject(new Error("実行が終了しました")));
    expect(finished()).toHaveTextContent(text);
  } else {
    await act(async () => accept());
    expect(finished()).toBeNull();
  }
  await user.keyboard("{Escape}");
  await open();
  if (outcome === "失敗") {
    await user.click(button("アシスタントの相談欄に移す"));
    expect(chat()).toHaveValue(text);
  } else {
    expect(finished()).toBeNull();
  }
  expect(send).toHaveBeenCalledTimes(1);
  expect(client.calls.filter(c => c.method === "sendChat")).toEqual([]);
});
