import { approvalHeadline } from "../lib/approval";
import type { Snapshot } from "../api/types";
import { handlingStep } from "../lib/overview";
import { REVIEW_LABEL, reviewStateOf, type DevRow, type ReviewState } from "./dev";

export type ReviewDisplay = ReviewState | "handling" | "approval";
export const reviewLabel: Record<ReviewDisplay, string> = {
  ...REVIEW_LABEL,
  shipped: "終了",
  handling: "Belph が対応中",
  approval: "承認待ち",
};

/** PR の判断先は、レビュー自身か、レビューが待っている修正のどちらか。元の仕事の承認は含めない。 */
export function reviewPriority(snapshot: Snapshot, row: DevRow) {
  const { gate, fix, review } = row;
  if (!gate || !review) return null;
  const approval = snapshot.approvals.find((a) => a.status === "pending" && (a.taskId === gate.id || a.taskId === fix?.id));
  if (approval) return { state: "approval" as const, taskId: approval.taskId!, reason: approvalHeadline(approval), human: true };
  if (review !== "needsYou") return { state: review, taskId: gate.id, reason: null, human: false };
  const owner = fix && reviewStateOf(gate, null) === "fixing" && gate.status === "blocked" ? fix : gate;
  const handling = handlingStep(snapshot, owner);
  if (handling) return { state: "handling" as const, taskId: owner.id, reason: handling, human: false };
  const reason = owner.needs || owner.blocker || owner.statusLine || owner.result?.split("\n")[0] || "レビュー結果を確認してください";
  return { state: review, taskId: owner.id, reason, human: true };
}
