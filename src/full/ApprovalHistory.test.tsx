import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { Approval, TaskEvent } from "../api/types";
import { ApprovalHistory, visibleOperations } from "./ApprovalHistory";

const command = "git -C D:/books/shop worktree add -b stock D:/books/stock main";
const approval: Approval = {
  id: "create", taskId: 13, requester: "worker", toolName: "Bash",
  summary: "Bash: git …", input: { command }, status: "allowed", createdAt: "", decidedAt: "",
};
const event = (id: number, request: string, decision: boolean, taskId = 13): TaskEvent => ({
  id, kind: "approval", taskId, at: "", text: decision ? "許可" : "承認待ち",
  approval: { ...approval, taskId, id: request }, approvalDecision: decision,
});

describe("作業履歴の承認", () => {
  it("同じ時刻・文面でも、判断が届いた ID とチケットだけをまとめる", () => {
    const old = { ...event(3, "a", false), approval: undefined, approvalDecision: undefined };
    const events = [event(1, "a", false), event(2, "b", false), old,
      event(4, "b", true), event(5, "a", false, 15), event(6, "a", true), event(7, "", false), event(8, "", true)];
    expect(visibleOperations(events.slice(0,4)).map(e => e.id)).toEqual([4,3,1]);
    expect(visibleOperations(events).map(e => e.id)).toEqual([8,7,6,5,4,3]);
  });
  it("許可した対象とコマンドを同じ行で追え、再実行ボタンは出さない", () => {
    render(<ApprovalHistory approval={approval} decision text="許可" />);
    expect(screen.getByText("許可").closest("summary")).toHaveTextContent("作成先 D:/books/stock");
    expect(screen.getByText(command).closest("details")).not.toHaveAttribute("open");
    expect(screen.queryByRole("button")).toBeNull();
  });
  it("却下理由中の区切り文字を保ち、時効と判断を区別する", () => {
    const { rerender } = render(<ApprovalHistory approval={{...approval, status:"denied"}} decision text="却下: 対象が違う: 返品のみ" />);
    expect(screen.getByText("対象が違う: 返品のみ")).toBeInTheDocument();
    rerender(<ApprovalHistory approval={{...approval, status:"expired"}} decision={false} text="承認待ち" />);
    expect(screen.getByText("期限切れ")).toBeInTheDocument();
    expect(screen.queryByText("却下")).toBeNull();
  });
});
