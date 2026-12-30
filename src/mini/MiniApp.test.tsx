import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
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

  it("全文を開くと実行されるコマンドがそのまま見える", async () => {
    await mount();
    expect(screen.getByText("全文")).toBeInTheDocument();
    expect(screen.getByText("git push origin fix/review-482", { selector: "pre" })).toBeInTheDocument();
  });

  it("一番古い承認をカードで出し、許可すると decideApproval を呼んでモードは切り替えない", async () => {
    const client = await mount();
    await arm();
    expect(screen.getByText("承認待ち")).toBeInTheDocument();
    expect(screen.getByText("Bash: git push origin fix/review-482")).toBeInTheDocument();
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
      summary: "Write: ~/notes/todo.md",
      createdAt: new Date(Date.now() - 10 * 60_000).toISOString(),
    };
    s.approvals.push(older);
    await mount(s);
    expect(screen.getByText("Write: ~/notes/todo.md")).toBeInTheDocument();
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
    expect(status).toHaveTextContent("週次レポートができました");
    expect(status.querySelector("svg.lucide-circle-check")).not.toBeNull();
    expect(status.closest(".mini-bubble")).toHaveClass("mini-bubble--enter");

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

  it("要対応が無ければ一言と最小限の数字を出す", async () => {
    const s = calm();
    s.tasks = s.tasks
      .filter((t) => t.status !== "needs_you")
      .map((t) => (t.status === "done" ? { ...t, updatedAt: new Date().toISOString() } : t));
    await mount(s);
    expect(screen.getByText("実行中 2件")).toBeInTheDocument();
    for (const stat of ["実行中 2", "新着 2", "ブロック 1", "本日完了 1"]) {
      expect(screen.getByText(stat)).toBeInTheDocument();
    }
    expect(screen.getByRole("img", { name: "Belph: 実行中" })).toBeInTheDocument();
  });
});

describe("MiniApp: 操作", () => {
  it("吹き出しをクリックするとボードを開く", async () => {
    const client = await mount(calm());
    expect(bubble()).toHaveTextContent(/#9 メジャー更新を含めるか/);
    fireEvent.click(bubble());
    expect(calls(client, "setMode")).toEqual([{ method: "setMode", args: ["full"] }]);
  });

  it("ロゴをクリックしてもボードを開く", async () => {
    const client = await mount(calm());
    fireEvent.click(screen.getByRole("img", { name: /^Belph: / }));
    expect(calls(client, "setMode")).toEqual([{ method: "setMode", args: ["full"] }]);
  });

  it("「ボードを開く」ボタンは1回だけ開く（吹き出しのクリックと二重にならない）", async () => {
    const client = await mount(calm());
    // 吹き出しの中の文字ボタン（ロゴのボタンも同じ名前なので、文字で区別する）
    fireEvent.click(screen.getByRole("button", { name: "ボードを開く" }));
    expect(calls(client, "setMode")).toHaveLength(1);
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
