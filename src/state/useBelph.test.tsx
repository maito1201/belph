import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { createMockClient, demoSnapshot } from "../api/mockClient";
import { useBelph } from "./useBelph";

describe("useBelph", () => {
  it("最初の snapshot より前に届いた変化を取りこぼさない（取り直す）", async () => {
    const client = createMockClient();
    let calls = 0;
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    const original = client.getSnapshot.bind(client);
    client.getSnapshot = async () => {
      calls += 1;
      if (calls === 1) {
        const stale = await original(); // 変化の前の状態
        await gate;
        return stale;
      }
      return original();
    };
    const { result } = renderHook(() => useBelph(client));
    await waitFor(() => expect(calls).toBe(1));

    // snapshot が届く前にタスクが止められた（tasks-changed が先に届く）
    const id = demoSnapshot().tasks[0].id;
    await act(async () => {
      await client.stopTask(id);
    });
    release();

    await waitFor(() => expect(calls).toBe(2));
    await waitFor(() => expect(result.current.snapshot?.tasks.find((t) => t.id === id)?.status).toBe("blocked"));
  });
});
