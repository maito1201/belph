import type { Task, TaskWorkspace } from "../api/types";

export function canStartTicket(task: Task) {
  return task.status === "todo" && task.executor === "background" && task.plan != null &&
    task.sessionId == null && task.activeRun == null && task.source !== "pr_gate" && task.source !== "pr_fix";
}

// 起点のブランチ名が同じでも、作業内容が更新されたら前の候補では開始しない。
export function sameWorkspace(a: TaskWorkspace, b: TaskWorkspace) {
  return a.taskId === b.taskId && a.updatedAt === b.updatedAt && a.state === b.state &&
    a.source === b.source && a.root === b.root && a.branch === b.branch && a.base === b.base && a.commit === b.commit;
}
