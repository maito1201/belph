import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createMockClient, demoSnapshot, type MockClient } from "../api/mockClient";
import type { Approval, Snapshot } from "../api/types";
import { APPROVAL_ARM_MS } from "../lib/approval";
import MiniApp, { RESIZE_DEBOUNCE_MS, TOAST_MS, withoutLeadingEmoji } from "./MiniApp";

// jsdom には ResizeObserver が無いので、呼び出しを手で起こせる偽物を置く
let observers: { cb: ResizeObserverCallback; targets: Element[] }[] = [];
class FakeResizeObserver {
  private entry: { cb: ResizeObserverCallback; targets: Element[] };
  constructor(cb: ResizeObserverCallback) {
    this.entry = { cb, targets: [] };
    observers.push(this.entry);
  }
  observe(el: Element) {
    this.entry.targets.push(el);
  }
  unobserve() {}
  disconnect() {
    observers = observers.filter((o) => o !== this.entry);
  }
}
const fireResize = () => observers.forEach((o) => o.cb([], o as unknown as ResizeObserver));

beforeEach(() => {
  observers = [];
  vi.stubGlobal("ResizeObserver", FakeResizeObserver);
  vi.useFakeTimers();
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const flush = () => act(() => vi.advanceTimersByTimeAsync(0));

async function mount(snapshot: Snapshot = demoSnapshot()): Promise<MockClient> {
  const client = createMockClient(snapshot, "mini");
  render(<MiniApp client={client} />);
  await flush();
  return client;
}

/** 吹き出しの文（#id と本文が別の要素に分かれるので、まとめて見る） */
const bubble = () => document.querySelector(".mini-bubble") as HTMLElement;

const calls = (client: MockClient, method: string) => client.calls.filter((c) => c.method === method);

/** 承認なし・知らせなしの静かな状態 */
function calm(): Snapshot {
  const s = demoSnapshot();
  s.approvals = [];
  return s;
}

/** 承認カードが出てから押せるようになるまで待つ */
const arm = () => act(() => vi.advanceTimersByTimeAsync(APPROVAL_ARM_MS));

function inventoryEdit() {
  const s = demoSnapshot();
  const request = s.approvals[0];
  const task = s.tasks.find(t => t.id === request.taskId)!;
  const path = "/books/inventory.csv";
  task.sessionId = "opencode:inventory";
  task.readGrants = [{ id: "stock", path, uses: 1 }];
  request.input = { toolCallId: "edit", rawInput: { filepath: path }, belphWorkspace: { cwd: "/shop" },
    belphApproval: { source: "opencode", intent: "edit", action: "file", target: path } };
  return { s, task, path };
}

describe("MiniApp: 承認待ち", () => {
  it("カードが出た直後の押下は受け付けない（差し替わった瞬間の誤許可を防ぐ）", async () => {
    const client = await mount();
    expect(screen.getByRole("button", { name: "許可" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "許可" }));
    await flush();
    expect(calls(client, "decideApproval")).toEqual([]);
    await arm();
    expect(screen.getByRole("button", { name: "許可" })).toBeEnabled();
  });

  it("Codex の承認は要約に隠れる後続行と作業先を最初から示す", async () => {
    const s = demoSnapshot();
    const command = "git status --short\ngit diff --name-only\ngit push origin fix/preorders";
    s.approvals[0].summary = "Bash: git status --short（ほか2行）";
    s.approvals[0].input = {
      command, cwd: "C:\\Bookstore\\Shop", reason: "予約商品の変更を反映",
      belphApproval: { source: "codex", action: "command", target: command },
    };
    const client = await mount(s);
    const body = screen.getByRole("region", { name: "承認する内容" });
    expect(body.querySelector("pre")?.textContent).toBe(command);
    expect(body).toHaveTextContent("作業フォルダー C:\\Bookstore\\Shop");
    expect(body).toHaveTextContent("予約商品の変更を反映");
    expect(body).not.toHaveTextContent("ほか2行");
    expect(body.querySelector("details")).toBeNull();
    fireEvent.click(body);
    expect(calls(client, "setMode")).toEqual([]);
  });

  it("一覧を見るコマンドでも追加の書き込み先は原文を開く前に示す", async () => {
    const s = demoSnapshot();
    const command = "git worktree list";
    s.approvals[0].input = {command, additionalPermissions:{fileSystem:{write:["D:/books/stock"]}},
      belphApproval:{source:"codex",action:"command",target:command}};
    await mount(s);
    const body = screen.getByRole("region", { name: "承認する内容" });
    expect(body.querySelector(".mini-approval__operation")).toHaveTextContent("追加権限");
    expect(body.querySelector(".mini-approval__subject")).toHaveTextContent("書き込み先 D:/books/stock");
    expect(body.querySelector(".mini-approval__summary")).toHaveTextContent(command);
    expect(body.querySelector("details pre")).toHaveTextContent("additionalPermissions");
  });

  it("作業ツリー作成の対象と変更を先に読み、長い理由の後にあるコマンド末尾が見えるまで許可できない", async () => {
    const s = demoSnapshot();
    const add = "git -C D:/books/shop -c core.autocrlf=input worktree add -b stock D:/books/stock main";
    const command = String.raw`"C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -Command '${add}'`;
    const reason = "返品の計算を直すため作業場所を分けます。".repeat(18);
    s.approvals[0].summary = "Bash: git worktree list …";
    s.approvals[0].input = {
      command, cwd: "D:/books/staff", reason, commandActions: [{ type: "unknown", command: add }],
      belphApproval: { source: "codex", action: "command", target: command },
    };
    const client = await mount(s);
    const body = screen.getByRole("region", { name: "承認する内容" });
    expect(body.querySelector(".mini-approval__operation")).toHaveTextContent("新しいブランチで作業ツリーを作成");
    expect(body.querySelector(".mini-approval__subject")).toHaveTextContent("作成先 D:/books/stock");
    expect(body.querySelector(".mini-approval__change")).toHaveTextContent("ブランチ stock · 起点 main · Git の実行場所 D:/books/shop");
    expect(body.querySelector(".mini-approval__cwd")).toHaveTextContent("作業フォルダー D:/books/staff");
    expect(body).not.toHaveTextContent("git worktree list");
    expect(body).toHaveTextContent(reason);
    expect(body.querySelectorAll("pre")).toHaveLength(1);
    expect(body.querySelector(".mini-approval__summary")?.textContent).toBe(command);
    expect(body.textContent?.endsWith(command)).toBe(true);
    Object.defineProperties(body, { clientHeight: { value: 320 }, scrollHeight: { value: 650 } });
    act(fireResize);
    await arm();
    const allow = screen.getByRole("button", { name: "許可" });
    expect(allow).toBeDisabled();
    expect(screen.getByRole("button", { name: "却下" })).toBeEnabled();
    fireEvent.click(allow);
    expect(calls(client, "decideApproval")).toEqual([]);
    fireEvent.scroll(body, { target: { scrollTop: 330 } });
    expect(allow).toBeEnabled();
    body.scrollTop = 0;
    fireEvent.click(allow);
    expect(calls(client, "decideApproval")).toEqual([]);
    fireEvent.scroll(body);
    expect(allow).toBeDisabled();
  });

  it("作業ツリー一覧の次に別コマンドを含む申請が来たら、前の判断材料を残さない", async () => {
    const s = demoSnapshot();
    const base = s.approvals[0];
    const command = "git -C D:/books/shop worktree list";
    s.approvals = [{ ...base, input: { command } }];
    const client = await mount(s);
    await arm();
    expect(screen.getByText("作業ツリーの一覧を確認")).toBeVisible();
    expect(bubble().querySelector(".mini-approval__subject")).toHaveTextContent("Git の実行場所 D:/books/shop");
    expect(bubble().querySelector(".mini-approval__change")).toBeNull();
    const mixed = command + "\npnpm run update-stock";
    act(() => client.emit("approvals-changed", [{ ...base, id: "mixed", input: { command: mixed } }]));
    expect(screen.getByText("コマンド実行")).toBeVisible();
    expect(bubble().querySelector(".mini-approval__subject")).toBeNull();
    expect(bubble().querySelector(".mini-approval__summary")?.textContent).toBe(mixed);
    expect(screen.getByRole("button", { name: "許可" })).toBeDisabled();
  });

  it("同じディレクトリでファイルが切り替わったら原文・理由・押下待ちを引き継がない", async () => {
    const s = demoSnapshot();
    const parentDir = "C:\\Bookstore\\exports" + "\\preorders".repeat(20);
    const reads = ["orders.csv", "stock.csv"].map(name => {
      const filepath = parentDir + "\\" + name;
      return {
        ...s.approvals[0], id: name, toolName: "ファイル", summary: parentDir.slice(0, 200) + "…",
        input: {
          kind: "other", toolCallId: name, status: "pending", rawInput: { filepath, parentDir }, locations: [{ path: filepath }],
          belphRepeatRead: filepath, belphWorkspace: { cwd: "C:\\Bookstore\\shop", relation: "outside" },
        },
      };
    });
    s.approvals = reads;
    const client = await mount(s);
    await arm();
    expect(screen.getByText("orders.csv")).toHaveClass("mini-approval__filename");
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    fireEvent.click(screen.getByRole("checkbox"));
    expect(screen.getByRole("button", { name: "再読み込みも許可" })).toBeEnabled();
    expect(bubble()).toHaveTextContent("作業フォルダー外のパスあり");
    expect(bubble()).not.toHaveTextContent("stock.csv");
    fireEvent.click(screen.getByText("依頼の原文"));
    fireEvent.click(screen.getByText("理由を添える"));
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "注文は集計対象外" } });
    act(() => client.emit("approvals-changed", [reads[1]]));
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(bubble().querySelector("details")).not.toHaveAttribute("open");
    expect(bubble().querySelector(".mini-approval__summary")?.textContent).toBe(reads[1].input.rawInput.filepath);
    expect(bubble()).not.toHaveTextContent("orders.csv");
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    expect(screen.getByText("今回だけ許可")).toBeDisabled();
    await arm();
    fireEvent.click(screen.getByText("理由を添える"));
    expect(screen.getByRole("textbox")).toHaveValue("");
    expect(calls(client, "decideApproval")).toEqual([]);
  });

  it("確認済みの読み取りだけに範囲を付け、入力を戻した場合には選択を解除する", async () => {
    const s = demoSnapshot();
    const path = "/books/inventory.csv";
    s.approvals[0].input = { toolCallId: "books", rawInput: { filepath: path }, belphWorkspace: { cwd: "/shop" },
      belphRepeatRead: path, belphApproval: { source: "opencode", intent: "read", action: "read", target: path } };
    const client = await mount(s);
    await arm();
    fireEvent.click(screen.getByRole("checkbox"));
    fireEvent.click(screen.getByText("理由を添える"));
    expect(screen.queryByRole("checkbox")).toBeNull();
    fireEvent.click(screen.getByText("戻る"));
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    fireEvent.click(screen.getByRole("checkbox"));
    fireEvent.click(screen.getByRole("button", { name: "再読み込みも許可" }));
    await flush();
    expect(calls(client, "decideApproval")).toEqual([{ method: "decideApproval", args: ["a-1", true, undefined, true] }]);
    const grant = (await client.getSnapshot()).tasks.find(t => t.id === 12)?.readGrants?.[0];
    expect(grant).toMatchObject({ path, uses: 0 });
  });

  it.each([false, true])("ミニから編集を却下し、選んだ場合だけ照合用の許可を渡す（選択 %s）", async selected => {
    const { s } = inventoryEdit();
    const client = await mount(s);
    await arm();
    fireEvent.click(screen.getByText("理由を添える"));
    expect(screen.queryByRole("checkbox")).toBeNull();
    const box = screen.getByRole("textbox");
    const reason = "在庫表を変更せずに報告してください";
    fireEvent.change(box, { target: { value: reason } });
    expect(box).toHaveFocus();
    const compare = screen.getByRole("checkbox", { name: /却下時と完了報告時/ });
    expect(compare).not.toBeChecked();
    if (selected) fireEvent.click(compare);
    fireEvent.click(screen.getByText("却下して送信"));
    await flush();
    expect(calls(client, "decideApproval").map(c => c.args)).toEqual([
      selected ? ["a-1", false, reason, false, "stock"] : ["a-1", false, reason],
    ]);
    expect(calls(client, "setMode")).toEqual([]);
  });

  it("照合の同意を理由の消去、取消、許可の交代に引き継がない。同名の別ファイルは対象外", async () => {
    const { s, task, path } = inventoryEdit();
    const client = await mount(s);
    await arm();
    fireEvent.click(screen.getByText("理由を添える"));
    const write = (value: string) => fireEvent.change(screen.getByRole("textbox"), { target: { value } });
    const check = () => fireEvent.click(screen.getByRole("checkbox"));
    write("集計だけお願いします");
    check();
    write(" ");
    expect(screen.queryByRole("checkbox")).toBeNull();
    write("集計だけお願いします");
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    check();
    fireEvent.click(screen.getByText("戻る"));
    fireEvent.click(screen.getByText("理由を添える"));
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    check();
    const replace = (id: string, path: string) => act(() => client.emit("tasks-changed", [
      { ...task, readGrants: [{ id, path, uses: 0 }] },
    ]));
    replace("next", path);
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    check();
    replace("other", "/returns/inventory.csv");
    expect(screen.queryByRole("checkbox")).toBeNull();
    fireEvent.click(screen.getByText("却下して送信"));
    await flush();
    expect(calls(client, "decideApproval")[0].args).toEqual(["a-1", false, "集計だけお願いします"]);
  });

  it("入力の末尾や窓の上部が隠れている間は許可だけを止める", async () => {
    await mount();
    await arm();
    const body = screen.getByRole("region", { name: "承認する内容" });
    Object.defineProperties(body, { clientHeight: { value: 180 }, scrollHeight: { value: 500 } });
    act(fireResize);
    expect(screen.getByText("許可")).toBeDisabled();
    expect(screen.getByText("却下")).toBeEnabled();
    expect(screen.getByText("理由を添える")).toBeEnabled();
    expect(screen.getByText(/末尾まで確認/)).toBeInTheDocument();
    fireEvent.scroll(body, { target: { scrollTop: 320 } });
    expect(screen.getByText("許可")).toBeEnabled();
    const card = bubble().querySelector(".mini-approval")!;
    vi.spyOn(card, "getBoundingClientRect").mockReturnValue(new DOMRect(4, -12, 220, 300));
    fireEvent.resize(window);
    expect(screen.getByText("許可")).toBeDisabled();
    expect(screen.getByText("却下")).toBeEnabled();
  });

  it("ネットワークは接続先とコマンド、追加権限と分類できない入力は原文を隠さない", async () => {
    const s = demoSnapshot();
    const base = s.approvals[0];
    s.approvals = [{ ...base, toolName: "books.example", input: {
      belphApproval: { source: "codex", action: "network", target: "books.example" }, command: "git fetch origin",
    } }];
    const client = await mount(s);
    expect(bubble().querySelector(".mini-approval__summary")).toHaveTextContent("books.example");
    expect(bubble().querySelector(".mini-approval__command")).toHaveTextContent("git fetch origin");
    act(() => client.emit("approvals-changed", [{ ...base, id: "permission", toolName: "Codex", input: {
      belphApproval: { source: "codex", action: "permissions", target: "ファイルの読み取り" },
      permissions: { read: ["C:\\Bookstore\\orders"] },
    } }]));
    expect(bubble()).toHaveTextContent("このターンの間");
    expect(bubble().querySelector(".mini-approval__original")).toHaveTextContent("orders");
    act(() => client.emit("approvals-changed", [{ ...base, id: "unknown", toolName: "book", input: {
      destination: "orders@example.invalid",
    } }]));
    expect(bubble().querySelector(".mini-approval__original")).toHaveTextContent("orders@example.invalid");
    expect(bubble().querySelector("details")).toBeNull();
  });

  it("一番古い承認をカードで出し、許可すると decideApproval を呼んでモードは切り替えない", async () => {
    const client = await mount();
    await arm();
    expect(screen.getByText("承認待ち")).toBeInTheDocument();
    expect(screen.getByText("コマンド実行")).toBeInTheDocument();
    expect(screen.getByText("git push origin fix/review-482")).toBeVisible();
    expect(screen.getByText("#12 PR #482 のレビュー指摘に対応")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "許可" }));
    await flush();

    expect(calls(client, "decideApproval")).toEqual([{ method: "decideApproval", args: ["a-1", true, undefined] }]);
    expect(calls(client, "setMode")).toEqual([]);
    // 片付いたら次に大事な「要対応」に戻る
    expect(screen.queryByText("承認待ち")).not.toBeInTheDocument();
    expect(bubble()).toHaveTextContent(/#9 メジャー更新を含めるか決めてください/);
  });

  it("ミニ表示のまま代替手順を添えて却下できる", async () => {
    const client = await mount();
    await arm();
    fireEvent.click(screen.getByRole("button", { name: "理由を添える" }));
    expect(screen.queryByRole("button", { name: "許可" })).toBeNull();
    const submit = screen.getByRole("button", { name: "却下する" });
    expect(submit).toBeDisabled();
    const box = screen.getByRole("textbox", { name: "却下の理由や代替手順" });
    fireEvent.click(box);
    fireEvent.change(box, { target: { value: " 差分だけ確認 " } });
    fireEvent.click(submit);
    await flush();
    expect(calls(client, "decideApproval")[0].args).toEqual(["a-1", false, "差分だけ確認"]);
    expect(calls(client, "setMode")).toEqual([]);
  });

  it("変換中の Esc は無視し、戻った後は理由のボタンに焦点を戻して同じ申請の下書きを保つ", async () => {
    const client = await mount();
    await arm();
    fireEvent.click(screen.getByText("理由を添える"));
    const box = screen.getByRole("textbox");
    const text = "注文は含めないでください。\n発送だけ集計します。";
    fireEvent.change(box, { target: { value: text } });
    fireEvent.keyDown(box, { key: "Escape", isComposing: true });
    expect(box).toHaveFocus();
    fireEvent.keyDown(box, { key: "Escape" });
    expect(screen.getByText("理由を添える")).toHaveFocus();
    fireEvent.click(screen.getByText("理由を添える"));
    expect(screen.getByRole("textbox")).toHaveValue(text);
    fireEvent.click(screen.getByText("戻る"));
    expect(screen.getByText("理由を添える")).toHaveFocus();
    fireEvent.click(screen.getByText("却下"));
    await flush();
    expect(calls(client, "decideApproval")[0].args).toEqual(["a-1", false, undefined]);
  });

  it("却下は allow=false で送る", async () => {
    const client = await mount();
    await arm();
    fireEvent.click(screen.getByRole("button", { name: "却下" }));
    await flush();
    expect(calls(client, "decideApproval")[0].args).toEqual(["a-1", false, undefined]);
    expect(calls(client, "setMode")).toEqual([]);
  });

  it("複数あれば古い方を出して残りの件数を添える", async () => {
    const s = demoSnapshot();
    const older: Approval = {
      ...s.approvals[0],
      id: "a-0",
      taskId: null,
      requester: "secretary",
      toolName: "Write",
      input: { file_path: "~/notes/todo.md", content: "集計" },
      summary: "Write: ~/notes/todo.md",
      createdAt: new Date(Date.now() - 10 * 60_000).toISOString(),
    };
    s.approvals.push(older);
    await mount(s);
    expect(screen.getByText("todo.md")).toBeVisible();
    expect(screen.getByText("アシスタントから")).toBeInTheDocument();
    expect(screen.getByText("他 1件")).toBeInTheDocument();
  });

  it("送れなかった時はボタンを戻して知らせる", async () => {
    const client = await mount();
    vi.spyOn(console, "error").mockImplementation(() => {});
    client.decideApproval = () => Promise.reject(new Error("offline"));
    await arm();
    fireEvent.click(screen.getByRole("button", { name: "許可" }));
    await flush();
    expect(screen.getByText("承認の送信に失敗しました")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "許可" })).toBeEnabled();
  });
});

describe("withoutLeadingEmoji", () => {
  it("本文先頭の絵文字だけを外す（種類のアイコンと二重にしない）", () => {
    expect(withoutLeadingEmoji("✅ #12 レビュー対応")).toBe("#12 レビュー対応");
    expect(withoutLeadingEmoji("⚠️ 収集に失敗しました")).toBe("収集に失敗しました");
    expect(withoutLeadingEmoji("#3 を追加 📌")).toBe("#3 を追加 📌");
  });
});

describe("MiniApp: 知らせ", () => {
  it("toast を種類のアイコン付きで出し、8秒で消える", async () => {
    const client = await mount(calm());
    act(() =>
      client.emit("toast", {
        kind: "done",
        text: "週次レポートができました",
        taskId: 13,
      }),
    );

    const status = screen.getByRole("status");
    expect(status).toHaveTextContent("#13 週次レポートができました");
    expect(status.querySelector("svg.lucide-circle-check")).not.toBeNull();
    expect(status.closest(".mini-bubble")).toHaveClass("mini-bubble--enter");
    fireEvent.click(screen.getByRole("button", { name: "#13 詳細を開く" }));
    expect(await client.takeTicketRequest()).toBe(13);

    await act(() => vi.advanceTimersByTimeAsync(TOAST_MS - 1));
    expect(screen.getByText("週次レポートができました")).toBeInTheDocument();
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(screen.queryByText("週次レポートができました")).not.toBeInTheDocument();
  });

  it("続けて来たら新しい方を出し、それぞれ届いてから8秒で消える", async () => {
    const client = await mount(calm());
    act(() =>
      client.emit("toast", {
        kind: "found",
        text: "チケットを1件追加",
        taskId: null,
      }),
    );
    await act(() => vi.advanceTimersByTimeAsync(5000));
    act(() =>
      client.emit("toast", {
        kind: "error",
        text: "収集に失敗しました",
        taskId: null,
      }),
    );
    expect(screen.getByRole("status")).toHaveTextContent("収集に失敗しました");
    expect(screen.getByRole("status").querySelector("svg.lucide-triangle-alert")).not.toBeNull();
    expect(screen.getAllByRole("button")).toEqual([screen.getByRole("button", { name: "フル表示に戻る" })]);

    await act(() => vi.advanceTimersByTimeAsync(3000)); // 1件目が消える
    expect(screen.getByRole("status")).toHaveTextContent("収集に失敗しました");
    await act(() => vi.advanceTimersByTimeAsync(5000)); // 2件目も消える
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    expect(screen.queryByText("チケットを1件追加")).not.toBeInTheDocument();
  });

  it("承認待ちがあれば知らせより承認を優先する", async () => {
    const client = await mount();
    act(() =>
      client.emit("toast", {
        kind: "info",
        text: "おはようございます",
        taskId: null,
      }),
    );
    expect(screen.getByText("承認待ち")).toBeInTheDocument();
    expect(screen.queryByText("おはようございます")).not.toBeInTheDocument();
  });
});

describe("MiniApp: 要対応と一言", () => {
  it("却下後の内容の違いは完了通知に隠れず、詳細を開いただけでは確認済みにしない", async () => {
    const s = calm();
    const base = s.tasks.find(t => t.executor === "background")!;
    const proof = { id: 46, fileName: "新刊の在庫.csv", comparison: "changed" as const, firstDifference: 17 };
    const result = { ...base, status: "done" as const, id: 18, rank: 1, title: "新刊の在庫を照合",
      completedFeedback: proof, result: "差は3冊です" };
    const question = { ...base, status: "needs_you" as const, id: 9, needs: "返品を含めますか" };
    const other = { ...result, id: 20, rank: 3, completedFeedback: { ...proof, id: 48, fileName: "文庫の在庫.csv" } };
    s.tasks = [question, other, result];
    const client = await mount(s);
    act(() => client.emit("toast", { kind: "done", taskId: 18, text: "照合完了" }));
    const open = screen.getByRole("button", { name: "#18 ファイルの違いを確認" });
    expect(open).toHaveAccessibleDescription(/却下時と内容が異なります.*新刊の在庫.csv.*#18 新刊の在庫を照合.*ほかに要対応 2件/);
    expect(bubble()).not.toHaveTextContent(/照合完了|差は3冊|文庫の在庫|返品を含めますか/);
    fireEvent.click(open);
    await flush();
    expect(calls(client, "setMode")).toEqual([{ method: "setMode", args: ["full", 18] }]);
    expect(calls(client, "acknowledgeChanges")).toEqual([]);
    expect(calls(client, "acknowledgeFileDifference")).toEqual([]);
    expect(bubble()).toHaveTextContent("新刊の在庫.csv");
    const reviewed = { ...result, completedFeedback: { ...proof, reviewed: true } };
    act(() => client.emit("tasks-changed", [question, other, reviewed]));
    expect(bubble()).toHaveTextContent(/文庫の在庫.csv.*ほかに要対応 1件/);
    act(() => client.emit("tasks-changed", [question, reviewed]));
    expect(bubble()).toHaveTextContent("#9 返品を含めますか");
    expect(bubble()).not.toHaveTextContent(/照合完了|他 1件|在庫.csv/);
    await act(() => vi.advanceTimersByTimeAsync(TOAST_MS));
    act(() => client.emit("tasks-changed", [result]));
    expect(bubble()).toHaveTextContent("新刊の在庫.csv");
    expect(bubble()).not.toHaveTextContent("ほかに要対応");
  });

  it("承認と未達を先に示し、同じ仕事の照合と二重に数えない。一致・未照合・再実行に確認は求めない", async () => {
    const s = demoSnapshot();
    const base = s.tasks.find(t => t.executor === "background")!;
    const proof = { id: 50, fileName: "新刊の在庫.csv", comparison: "changed" as const };
    const task = { ...base, id: 18, title: "在庫表の照合", status: "done" as const, completedFeedback: proof };
    s.tasks = [{ ...task, missedInstructions: [60] }];
    s.approvals = [{ ...s.approvals[0], taskId: 18 }];
    const client = await mount(s);
    expect(bubble()).toHaveClass("mini-bubble--approval");
    act(() => client.emit("approvals-changed", []));
    expect(bubble()).toHaveClass("mini-bubble--delivery");
    expect(bubble()).not.toHaveTextContent(/他 1件|ほかに要対応/);
    act(() => client.emit("tasks-changed", [task]));
    expect(bubble()).toHaveClass("mini-bubble--difference");
    for (const patch of [
      { completedFeedback: { ...proof, comparison: "same" as const } },
      { completedFeedback: { ...proof, comparison: "unknown" as const } },
      { completedFeedback: { ...proof, fileName: undefined } },
      { status: "running" as const },
    ]) {
      act(() => client.emit("tasks-changed", [{ ...task, ...patch }]));
      expect(bubble()).not.toHaveTextContent(/内容が異なります|新刊の在庫.csv|要対応/);
    }
  });

  it("承認の次は送信を確認する仕事。指示や返信の本文を出さず、開いても再送しない", async () => {
    const s = demoSnapshot();
    const base = s.tasks[0];
    const question = { ...base, id: 22, status: "needs_you" as const, needs: "本棚をどちらに置きますか", priority: 2 };
    const current = {
      ...base, id: 31, rank: 1, status: "done" as const, title: "棚卸し", missedInstructions: [4, 5],
      uncertainInstructions: [6], statusLine: "表示しない進捗",
      unreadReplies: { firstId: 7, lastId: 7, count: 1, preview: "表示しない返答" },
    };
    const next = { ...base, id: 23, rank: 2, status: "running" as const, title: "在庫確認", uncertainInstructions: [8] };
    s.tasks = [question, next, current];
    s.approvals = [{ ...s.approvals[0], taskId: current.id }];
    const client = await mount(s);
    act(() => client.emit("toast", { kind: "info", text: "表示しない通知", taskId: current.id }));
    expect(bubble()).toHaveTextContent("承認待ち");
    expect(bubble()).not.toHaveTextContent("指示の送信を確認");
    act(() => client.emit("approvals-changed", []));
    expect(bubble()).toHaveClass("mini-bubble--delivery");
    const status = screen.getByRole("status");
    expect(status).toHaveTextContent("未送信 2件 · 受信未確認 1件");
    expect(status).toHaveTextContent("#31 棚卸し");
    expect(status).toHaveTextContent("他 1件");
    expect(status).not.toHaveTextContent(/表示しない|本棚|在庫確認/);
    fireEvent.click(screen.getByRole("button", { name: "#31 指示の送信を確認" }));
    expect(calls(client, "setMode")).toEqual([{ method: "setMode", args: ["full", 31] }]);
    expect(calls(client, "messageTask")).toEqual([]);
    expect(calls(client, "acknowledgeDeliveryIssue")).toEqual([]);
    await act(() => vi.advanceTimersByTimeAsync(TOAST_MS));
    act(() => client.emit("tasks-changed", [question, next]));
    expect(bubble()).toHaveTextContent("#23 在庫確認");
    expect(bubble()).toHaveTextContent("受信未確認 1件");
    expect(bubble()).not.toHaveTextContent(/他 1件|未送信|棚卸し/);
    act(() => client.emit("tasks-changed", [question, { ...next, missedInstructions: [9], uncertainInstructions: [] }]));
    expect(bubble()).toHaveTextContent("未送信 1件");
    expect(bubble()).not.toHaveTextContent("受信未確認");
    act(() => client.emit("tasks-changed", [question, { ...next, uncertainInstructions: [], awaitingReplies: 1 }]));
    expect(bubble()).toHaveTextContent("#22 本棚をどちらに置きますか");
  });

  it.each([
    "実行役の利用制限で止まりました。自動再試行の予約はありません。時間をおいて再開してください。",
    "エラーで止まりました: HTTP 429 Too Many Requests",
  ])("利用制限の停止は質問や一時的なエラー通知にせず、再開方法と対象を残す (%s)", async needs => {
    const s = calm();
    const task = s.tasks.find(t => t.id === 13)!;
    s.tasks = [{ ...task, status: "needs_you", needs }];
    const client = await mount(s);
    act(() => client.emit("toast", { kind: "error", taskId: 13, text: "#13 週次レポートの下書き がエラーで停止しました" }));
    act(() => client.emit("toast", { kind: "needs_you", taskId: 13, text: needs }));
    const status = screen.getByRole("status");
    expect(status).toHaveTextContent("利用制限で一時停止");
    expect(status).toHaveTextContent("#13 週次レポートの下書き");
    expect(status).toHaveTextContent("再試行の予約なし");
    expect(status).not.toHaveTextContent(/要対応|HTTP|エラー|ボードから再開/);
    act(() => client.emit("settings-changed", { ...s.settings, autopilot: false }));
    expect(status).toHaveTextContent("自動実行オフ · 予約なし");
    fireEvent.click(screen.getByRole("button", { name: "#13 再開方法を確認" }));
    expect(calls(client, "setMode")).toEqual([{ method: "setMode", args: ["full", 13] }]);
    expect(calls(client, "messageTask")).toEqual([]);
    expect(calls(client, "scheduleResumeOnce")).toEqual([]);
    act(() => client.emit("tasks-changed", [task]));
    expect(bubble()).toHaveTextContent("実行中 1件");
    expect(bubble()).not.toHaveTextContent(/停止|HTTP|エラー/);
  });

  it("利用枠の更新予定と仕事の再開予約を分け、更新時刻が未定なら前の時刻を消す", async () => {
    vi.setSystemTime(new Date(2026, 11, 31, 23, 50));
    const s = calm();
    const task = s.tasks.find(t => t.id === 13)!;
    s.tasks = [{ ...task, status: "needs_you", needs: "実行役の利用制限で止まりました。", canScheduleResume: true }];
    s.engine.resumeAtLimit = new Date(2027, 0, 1, 0, 25).getTime() / 1000;
    const client = await mount(s);
    expect(bubble()).toHaveTextContent("利用枠の更新予定 1/1 00:25");
    expect(bubble()).not.toHaveTextContent(/再開|自動再試行/);
    act(() => client.emit("engine-changed", { ...s.engine, resumeAtLimitUnknown: true }));
    expect(bubble()).toHaveTextContent("更新時刻未定 · 予約なし");
    expect(bubble()).not.toHaveTextContent("00:25");
    act(() => client.emit("tasks-changed", [{ ...s.tasks[0], resumeOnceAt: new Date(2027, 0, 1, 0, 30).toISOString() }]));
    expect(bubble()).toHaveTextContent("1/1 00:30 以降に1回だけ再開");
    expect(bubble()).not.toHaveTextContent(/未定|予約なし/);
  });

  it("再起動後にこの停止の更新予定だけが残っていれば、予約と区別し時刻を過ぎたら表示を外す", async () => {
    vi.setSystemTime(new Date(2026, 11, 31, 23, 50));
    const s = calm();
    const task = s.tasks.find(t => t.id === 13)!;
    s.engine.rateLimitUtilization = null;
    s.tasks = [{ ...task, status:"needs_you", needs:"実行役の利用制限で止まりました。",
      canScheduleResume:true, resumeLimitAt:Date.now()/1000 + 35*60 }];
    const client = await mount(s);
    expect(bubble()).toHaveTextContent("利用枠の更新予定 1/1 00:25");
    expect(bubble()).not.toHaveTextContent("1回だけ再開");
    await act(() => vi.advanceTimersByTimeAsync(35*60_000));
    expect(bubble()).not.toHaveTextContent("00:25");
    expect(bubble()).toHaveTextContent("予約なし");
    expect(calls(client, "scheduleResumeOnce")).toEqual([]);
  });

  it("再起動後も時刻未定と予約なしを伝え、該当の停止だけを開き、新しい使用率で表示を戻す", async () => {
    const s = calm();
    const task = s.tasks.find(t => t.id === 13)!;
    s.engine.rateLimitUtilization = null;
    s.tasks = [{ ...task, status:"needs_you", sessionId:"codex:bookstore",
      needs:"実行役の利用制限で止まりました。", canScheduleResume:true, resumeLimitAtUnknown:true }];
    const client = await mount(s);
    expect(bubble()).toHaveTextContent("更新時刻未定 · 予約なし");
    expect(bubble()).not.toHaveTextContent(/15分後|更新予定/);
    fireEvent.click(screen.getByRole("button", { name: "#13 再開方法を確認" }));
    expect(await client.takeTicketRequest()).toBe(13);
    expect(calls(client, "messageTask")).toEqual([]);
    expect(calls(client, "scheduleResumeOnce")).toEqual([]);
    act(() => client.emit("engine-changed", {...s.engine, rateLimitUtilization:0}));
    expect(bubble()).not.toHaveTextContent("未定");
    expect(bubble()).toHaveTextContent("予約なし");
  });

  it("再開した仕事がアプリ終了で中断したら、更新予定より自動再開しないことを優先する", async () => {
    const s = calm();
    s.engine.resumeAtLimit = Date.now() / 1000 + 900;
    const task = s.tasks.find(t => t.id === 13)!;
    s.tasks = [{ ...task, status: "needs_you", interruptedOnce: true, needs: "予約で再開した作業がアプリの終了で中断しました。" }];
    const client = await mount(s);
    act(() => client.emit("toast", { kind: "needs_you", taskId: 13, text: "再開してください" }));
    expect(bubble()).toHaveTextContent("アプリ終了で作業が中断しました");
    expect(bubble()).toHaveTextContent("自動では再開しません");
    expect(bubble()).not.toHaveTextContent(/利用枠|利用制限|再開してください/);
    fireEvent.click(screen.getByRole("button", { name: "#13 再開方法を確認" }));
    expect(await client.takeTicketRequest()).toBe(13);
    expect(calls(client, "messageTask")).toEqual([]);
  });

  it("再試行は次に動く案件と時刻だけを表示し、自動実行オフでは保留と伝える", async () => {
    const s = calm();
    const t = s.tasks.find(t => t.id === 13)!;
    const retry = {
      ...t, status: "blocked" as const, queued: true,
      blocker: "実行役の5時間枠を使い切りました", retryAt: new Date(2026, 4, 2, 10, 30).toISOString(),
    };
    s.tasks = [
      { ...retry, id: 30, title: "請求書の再集計", retryAt: new Date(2026, 4, 2, 11, 15).toISOString() },
      retry,
    ];
    const client = await mount(s);
    act(() => client.emit("toast", { kind: "blocked", taskId: 13, text: "確認が必要です" }));
    const status = screen.getByRole("status");
    expect(status).toHaveTextContent("10:30 以降に自動再試行");
    expect(status).toHaveTextContent("#13 週次レポートの下書き");
    expect(status).toHaveTextContent("実行役の5時間枠を使い切りました");
    expect(status).toHaveTextContent("他 1件");
    expect(status).not.toHaveTextContent(/確認が必要|ブロック|要対応|請求書/);
    fireEvent.click(screen.getByRole("button", { name: "#13 再開予定を確認" }));
    expect(await client.takeTicketRequest()).toBe(13);
    act(() => client.emit("settings-changed", { ...s.settings, autopilot: false }));
    expect(status).toHaveTextContent("自動実行オフ");
    expect(status).toHaveTextContent("10:30 の再試行は保留");
    expect(status).not.toHaveTextContent("以降に自動再試行");
  });

  it("再試行予定より実際の質問を優先し、起動に失敗したときは再試行を約束しない", async () => {
    const s = calm();
    const question = s.tasks.find(t => t.id === 9)!;
    const retry = s.tasks.find(t => t.id === 13)!;
    Object.assign(retry, { status: "blocked", queued: true, retryAt: new Date().toISOString() });
    s.tasks = [retry, question];
    const client = await mount(s);
    expect(bubble()).toHaveTextContent("#9 メジャー更新を含めるか");
    expect(bubble()).not.toHaveTextContent(/他 1件|再試行|週次レポート/);
    act(() => client.emit("engine-changed", { ...s.engine, workerWaits: { 13: "起動待ち · pstack が必要" } }));
    act(() => client.emit("tasks-changed", [retry]));
    expect(bubble()).toHaveTextContent("起動待ち · pstack が必要");
    expect(bubble()).not.toHaveTextContent(/自動再試行|メジャー更新/);
  });

  it("優先度の高い停止や中断より問いを先に出し、残りの判断と再開を別に数える", async () => {
    const s = calm();
    const question = { ...s.tasks.find(t => t.id === 9)!, priority:1 };
    const other = { ...question, id:29, priority:0, needs:"返品先を変えますか？" };
    const paused = { ...s.tasks.find(t => t.id === 13)!, priority:2, status:"needs_you" as const,
      needs:"エラーで止まりました: HTTP 429 Too Many Requests" };
    const interrupted = { ...paused, id:30, interruptedOnce:true, needs:"アプリ終了で停止" };
    s.tasks = [paused, interrupted, other, question];
    const client = await mount(s);
    act(() => client.emit("toast", { kind:"error", taskId:13, text:"停止しました" }));
    expect(bubble()).toHaveTextContent("#9 メジャー更新を含めるか");
    expect(bubble()).toHaveTextContent("判断待ち 1件 · 再開の確認 2件");
    expect(bubble()).not.toHaveTextContent(/#13|他 3件|HTTP/);
    fireEvent.click(screen.getByRole("button", {name:"#9 詳細を開く"}));
    expect(await client.takeTicketRequest()).toBe(9);
    act(() => client.emit("tasks-changed", [paused, interrupted, other]));
    expect(bubble()).toHaveTextContent("#29 返品先を変えますか？");
    expect(bubble()).not.toHaveTextContent("判断待ち");
    act(() => client.emit("tasks-changed", [paused, interrupted]));
    expect(bubble()).toHaveTextContent("利用制限で一時停止");
    expect(bubble()).toHaveTextContent("他 1件");
    expect(calls(client, "messageTask")).toHaveLength(0);
  });

  it("予約期限に間に合わない仕事だけをまとめ、質問の次に期限が早い予約を開く", async () => {
    vi.setSystemTime(new Date(2026, 11, 31, 23, 35));
    const s = calm();
    const question = s.tasks.find(t => t.id === 9)!;
    const task = s.tasks.find(t => t.id === 13)!;
    const paused = { ...task, status:"needs_you" as const, needs:"実行役の利用制限で止まりました。" };
    const late = { ...paused, resumeOnceAt:new Date(2026, 11, 31, 23, 10).toISOString() };
    const other = { ...late, id:28, priority:2, resumeOnceAt:new Date(2026, 11, 31, 23, 25).toISOString() };
    const scheduled = { ...late, id:29, resumeOnceAt:new Date(2027, 0, 1, 0, 50).toISOString() };
    s.tasks = [other, scheduled, { ...paused, id:30 }, late];
    s.engine.resumeAtLimit = new Date(2027, 0, 1, 0, 25).getTime() / 1000;
    const client = await mount(s);
    expect(bubble()).toHaveTextContent("利用枠の更新が間に合いません");
    expect(bubble()).toHaveTextContent("#13 週次レポートの下書き");
    expect(bubble()).toHaveTextContent("予約期限 1/1 00:10");
    expect(bubble()).toHaveTextContent("更新予定 1/1 00:25");
    expect(bubble()).toHaveTextContent("他 1件");
    act(() => client.emit("tasks-changed", [...s.tasks, question]));
    expect(bubble()).toHaveTextContent("#9 メジャー更新を含めるか");
    expect(bubble()).toHaveTextContent("再開の確認 3件");
    act(() => client.emit("tasks-changed", [late]));
    fireEvent.click(screen.getByRole("button", {name:"#13 再開予定を確認"}));
    expect(await client.takeTicketRequest()).toBe(13);
    expect(calls(client, "cancelResumeOnce")).toHaveLength(0);
    expect(calls(client, "scheduleResumeOnce")).toHaveLength(0);
    expect(calls(client, "messageTask")).toHaveLength(0);
    act(() => client.emit("engine-changed", { ...s.engine, resumeAtLimitUnknown:true }));
    expect(bubble()).not.toHaveTextContent(/間に合いません|00:25/);
    const wait = { at:late.resumeOnceAt, cause:"limit" as const, resetAt:s.engine.resumeAtLimit };
    act(() => client.emit("engine-changed", { ...s.engine, resumeAtLimit:undefined, resumeWaits:{ 13:wait } }));
    expect(bubble()).toHaveTextContent("更新予定 1/1 00:25");
    act(() => client.emit("tasks-changed", [{ ...late, resumeOnceAt:scheduled.resumeOnceAt }]));
    expect(bubble()).toHaveTextContent("1/1 00:50 以降に1回だけ再開");
    expect(bubble()).not.toHaveTextContent(/間に合いません|00:25/);
  });

  it("自動再試行待ちはブロック通知を抑え、自動運転を切ると知らせる", async () => {
    const s = calm();
    const t = s.tasks.find(t => t.status === "blocked")!;
    t.queued = true;
    s.tasks = [t];
    s.settings.autopilot = true;
    const client = await mount(s);
    act(() => client.emit("toast", { kind: "blocked", taskId: t.id, text: "確認が必要です" }));
    expect(bubble()).toHaveTextContent("Belph が対応中 1件");
    expect(bubble()).not.toHaveTextContent("ブロック");
    act(() => client.emit("settings-changed", { ...s.settings, autopilot: false }));
    expect(bubble()).toHaveTextContent("確認が必要です");
  });

  it("推進役に渡った質問の通知を抑え、判断せず終了したら再び提示する", async () => {
    const s = calm();
    const t = s.tasks.find((t) => t.status === "needs_you")!;
    s.engine.agents = { pusher: "推進役" };
    s.engine.assessing = { pusher: { [t.id]: t.updatedAt } };
    const client = await mount(s);
    act(() => client.emit("toast", { kind: "needs_you", taskId: t.id, text: "回答してください" }));
    expect(bubble()).toHaveTextContent("Belph が対応中 1件");
    expect(screen.queryByText("回答してください")).toBeNull();
    await act(() => vi.advanceTimersByTimeAsync(TOAST_MS));
    act(() => client.emit("engine-changed", { ...s.engine, agents: {}, assessing: {} }));
    expect(bubble()).toHaveTextContent(`#${t.id}`);
  });

  it("needs_you は優先度の高いものを出し、複数なら件数を添える", async () => {
    const s = calm();
    const base = s.tasks.find((t) => t.status === "needs_you")!;
    s.tasks.push({
      ...base,
      id: 30,
      title: "請求書の確認",
      needs: null,
      priority: 2,
    });
    await mount(s);
    expect(bubble()).toHaveTextContent(/#30 請求書の確認/);
    expect(screen.getByText("他 1件")).toBeInTheDocument();
  });

  it("実行役の更新がないとき、送信待ちの指示がある仕事を直接開き、再送しない", async () => {
    vi.setSystemTime(new Date(2027, 0, 1, 0, 5));
    const s = calm();
    const task = s.tasks.find(t => t.id === 13)!;
    s.tasks = [{
      ...task, quietSince: new Date(2026, 11, 31, 23, 52).toISOString(), updatedAt: new Date().toISOString(),
      instructionQueue: [{ id: 51, kind: "pending_instruction" }, { id: 52, kind: "steering_instruction" }],
    }];
    const client = await mount(s);
    const status = screen.getByRole("status");
    expect(status).toHaveTextContent("実行役の更新なし");
    expect(status).toHaveTextContent("12/31 23:52 から");
    expect(status).toHaveTextContent("送信待ち 1件");
    expect(status).toHaveTextContent("#13 週次レポートの下書き");
    expect(status).not.toHaveTextContent(/未送信|停止|要対応|返答待ち|実行中/);
    vi.useRealTimers();
    const user = userEvent.setup();
    await user.tab();
    expect(screen.getByRole("button", { name: "#13 やりとりを確認" })).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(await client.takeTicketRequest()).toBe(13);
    expect(calls(client, "messageTask")).toEqual([]);
    expect(calls(client, "readReplies")).toEqual([]);
    expect(calls(client, "withdrawInstruction")).toEqual([]);
  });

  it("返答待ちと途中経過の届いた結果待ちを分け、報告の再開や解決で概況へ戻す", async () => {
    const s = calm();
    const task = s.tasks.find(t => t.id === 13)!;
    const quietSince = new Date(Date.now() - 12 * 60000).toISOString();
    const waiting = { ...task, awaitingReplies: 2, pendingProgress: { 51: 53 } };
    s.tasks = [waiting];
    const client = await mount(s);
    expect(bubble()).toHaveTextContent(/^実行中 1件$/);
    act(() => client.emit("tasks-changed", [{ ...waiting, quietSince }]));
    expect(bubble()).toHaveTextContent("返答待ち 1件");
    expect(bubble()).toHaveTextContent("結果待ち 1件");
    expect(bubble()).not.toHaveTextContent(/送信待ち|未送信/);
    act(() => client.emit("tasks-changed", [waiting]));
    expect(bubble()).toHaveTextContent(/^実行中 1件$/);
    act(() => client.emit("tasks-changed", [{ ...task, quietSince }]));
    expect(bubble()).toHaveTextContent(/^実行中 1件$/);
    expect(screen.queryByRole("button", { name: /やりとりを確認/ })).toBeNull();
    act(() => client.emit("tasks-changed", [{ ...waiting, quietSince, status: "done" }]));
    expect(bubble()).not.toHaveTextContent(/更新なし|返答待ち/);
  });

  it("質問・再開予定・未達が片付いたら、ボード順で更新のない仕事を一つだけ表示する", async () => {
    const s = calm();
    const question = s.tasks.find(t => t.id === 9)!;
    const worker = s.tasks.find(t => t.id === 13)!;
    const quiet = { ...worker, awaitingReplies: 1, quietSince: new Date(Date.now() - 12 * 60000).toISOString() };
    const first = { ...quiet, id: 31, rank: 1, title: "出荷の確認" };
    const retry = { ...worker, id: 28, status: "blocked" as const, queued: true, retryAt: new Date().toISOString() };
    s.tasks = [quiet, first, retry, question];
    const client = await mount(s);
    expect(bubble()).toHaveTextContent("#9 メジャー更新を含めるか");
    act(() => client.emit("tasks-changed", [quiet, first, retry]));
    expect(bubble()).toHaveTextContent("自動再試行");
    act(() => client.emit("tasks-changed", [{ ...quiet, uncertainInstructions: [54] }, first]));
    expect(bubble()).toHaveTextContent("受信未確認 1件");
    act(() => client.emit("tasks-changed", [quiet, first]));
    expect(bubble()).toHaveTextContent("#31 出荷の確認");
    expect(bubble()).toHaveTextContent("他 1件");
    expect(bubble()).not.toHaveTextContent("#13");
    act(() => client.emit("tasks-changed", [quiet]));
    expect(bubble()).toHaveTextContent("#13 週次レポートの下書き");
    expect(bubble()).not.toHaveTextContent(/#31|他 1件/);
  });

  it("概況で伝えた件数は繰り返さず、残りの状態だけ数字を添える", async () => {
    const s = calm();
    s.tasks = s.tasks
      .filter((t) => t.status !== "needs_you")
      .map((t) => (t.status === "done" ? { ...t, updatedAt: new Date().toISOString() } : t));
    await mount(s);
    expect(screen.getByText("実行中 2件")).toBeInTheDocument();
    expect(screen.queryByText("実行中 2")).toBeNull();
    for (const stat of ["新着 2", "ブロック 1", "本日完了 1"]) {
      expect(screen.getByText(stat)).toBeInTheDocument();
    }
    expect(screen.getByRole("img", { name: "Belph: 実行中" })).toBeInTheDocument();
  });
});

describe("MiniApp: 操作", () => {
  it("判断が必要な仕事の番号と質問を読み、Enter でその詳細だけを開く", async () => {
    const client = await mount(calm());
    vi.useRealTimers();
    const user = userEvent.setup();
    expect(bubble()).toHaveTextContent(/#9 メジャー更新を含めるか/);
    await user.tab();
    const button = screen.getByRole("button", { name: "#9 詳細を開く" });
    expect(button).toHaveFocus();
    expect(button).toHaveAccessibleDescription(/メジャー更新を含めるか/);
    await user.keyboard("{Enter}");
    expect(calls(client, "setMode")).toEqual([{ method: "setMode", args: ["full", 9] }]);
    expect(calls(client, "messageTask")).toEqual([]);
  });

  it("1回の再開予約を Space で開き、予約は取り消さない", async () => {
    const s = calm();
    s.settings.autopilot = false;
    const t = s.tasks.find(t => t.id === 13)!;
    s.tasks = [{ ...t, status: "needs_you", needs: "実行役の利用制限で止まりました。",
      resumeOnceAt: new Date(Date.now() + 15 * 60000).toISOString() }];
    const client = await mount(s);
    vi.useRealTimers();
    const user = userEvent.setup();
    const button = screen.getByRole("button", { name: "#13 再開予定を確認" });
    expect(button).toHaveAccessibleDescription(/以降に1回だけ再開/);
    button.focus();
    await user.keyboard(" ");
    expect(await client.takeTicketRequest()).toBe(13);
    expect(calls(client, "cancelResumeOnce")).toEqual([]);
    expect(calls(client, "messageTask")).toEqual([]);
  });

  it("押したまま別の仕事の質問に入れ替わったら、離しても別の仕事を開かない", async () => {
    const s = calm();
    const client = await mount(s);
    vi.useRealTimers();
    const user = userEvent.setup();
    const first = screen.getByRole("button", { name: "#9 詳細を開く" });
    await user.pointer({ target: first, keys: "[MouseLeft>]" });
    const other = { ...s.tasks.find(t => t.id === 9)!, id: 27, needs: "倉庫を変更しますか？" };
    act(() => client.emit("tasks-changed", [other]));
    const next = screen.getByRole("button", { name: "#27 詳細を開く" });
    expect(first).not.toBeInTheDocument();
    await user.pointer({ target: next, keys: "[/MouseLeft]" });
    expect(calls(client, "setMode")).toEqual([]);
    await user.click(next);
    expect(calls(client, "setMode")).toEqual([{ method: "setMode", args: ["full", 27] }]);
  });

  it("質問が表示されていてもマスコットは対象の仕事を指定せずフル表示に戻る", async () => {
    const client = await mount(calm());
    fireEvent.click(screen.getByRole("img", { name: /^Belph: / }));
    expect(calls(client, "setMode")).toEqual([{ method: "setMode", args: ["full"] }]);
  });

  it("全体の概況ではマスコットだけから通常の表示に戻る", async () => {
    const s = calm();
    s.tasks = [];
    const client = await mount(s);
    expect(screen.getAllByRole("button")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "フル表示に戻る" }));
    expect(calls(client, "setMode")).toEqual([{ method: "setMode", args: ["full"] }]);
  });

  it("持ち手はドラッグ領域で、クリック対象（ロゴ）とは別の要素", async () => {
    await mount(calm());
    const grip = document.querySelector("[data-tauri-drag-region]");
    expect(grip).not.toBeNull();
    expect(grip?.querySelector("svg")).toBeNull();
  });
});

describe("MiniApp: ウィンドウの大きさ合わせ", () => {
  it("中身の大きさを切り上げて100ms後に送り、変わった時だけ送り直す", async () => {
    let size = { width: 250.3, height: 89.6 };
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(
      () =>
        ({
          ...size,
          x: 0,
          y: 0,
          top: 0,
          left: 0,
          right: size.width,
          bottom: size.height,
        }) as DOMRect,
    );
    const client = await mount(calm());

    fireResize();
    fireResize();
    await act(() => vi.advanceTimersByTimeAsync(RESIZE_DEBOUNCE_MS - 1));
    expect(calls(client, "resizeMini")).toEqual([]);
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(calls(client, "resizeMini")).toEqual([{ method: "resizeMini", args: [251, 90] }]);

    fireResize();
    await act(() => vi.advanceTimersByTimeAsync(RESIZE_DEBOUNCE_MS));
    expect(calls(client, "resizeMini")).toHaveLength(1);

    size = { width: 300, height: 140 };
    fireResize();
    await act(() => vi.advanceTimersByTimeAsync(RESIZE_DEBOUNCE_MS));
    expect(calls(client, "resizeMini").map((c) => c.args)).toEqual([
      [251, 90],
      [300, 140],
    ]);
  });
});
