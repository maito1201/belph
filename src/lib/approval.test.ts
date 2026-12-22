import { describe, expect, it } from "vitest";
import type { Approval } from "../api/types";
import { approvalDetail } from "./approval";

const approval = (toolName: string, input: unknown): Approval => ({
  id: "a",
  taskId: null,
  requester: "worker",
  toolName,
  input,
  summary: "",
  status: "pending",
  createdAt: "2026-10-13T00:00:00+09:00",
  decidedAt: null,
});

describe("approvalDetail", () => {
  it("Bash は複数行のコマンドを省略せずに返す", () => {
    expect(approvalDetail(approval("Bash", { command: "cd repo\nrm -rf build", description: "x" }))).toBe(
      "cd repo\nrm -rf build",
    );
  });

  it("それ以外は入力の JSON を整形して返す", () => {
    expect(approvalDetail(approval("mcp__slack__send", { channel: "#dev", text: "hi" }))).toBe(
      '{\n  "channel": "#dev",\n  "text": "hi"\n}',
    );
  });
});
