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
  it("起動時の作業フォルダーと依頼の全文を併記する", () => {
    const input = {
      toolCallId: "lookup",
      belphWorkspace: { cwd: "/books", relation: "outside" },
      rawInput: { directories: ["/orders"], patterns: ["/orders/**"], command: "ls /orders" },
    };
    const detail = approvalDetail(approval("OpenCode", input));
    expect(detail).toContain("作業フォルダー  /books");
    expect(detail).toContain("影響範囲は未確認");
    expect(detail).toContain(JSON.stringify(input, null, 2));
  });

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
