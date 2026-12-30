import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { BelphClient } from "./client";

export const tauriClient: BelphClient = {
  getSnapshot: () => invoke("get_snapshot"),
  checkPstack: () => invoke("check_pstack"),
  getAgentModels: (provider) => invoke("get_agent_models", { provider }),
  checkAgentModel: (provider) => invoke("check_agent_model", { provider }),
  sendChat: (text) => invoke("send_chat", { text }),
  decideApproval: (id, allow, message, repeatRead) => invoke("decide_approval", { id, allow, message: message ?? null, repeatRead: repeatRead ?? false }),
  revokeRead: (taskId, grantId) => invoke("revoke_read", { taskId, grantId }),
  getTaskEffort: () => invoke("get_task_effort"),
  getTaskEvents: (taskId) => invoke("get_task_events", { taskId }),
  getTaskDiff: (taskId) => invoke("get_task_diff", { taskId }),
  getChecks: () => invoke("get_checks"),
  getAutomationRuns: () => invoke("get_automation_runs"),
  setTaskPlan: (taskId, plan) => invoke("set_task_plan", { taskId, plan }),
  moveTask: (taskId, beforeId) => invoke("move_task", { taskId, beforeId }),
  acknowledgeDeliveryIssue: (taskId, eventId) => invoke("acknowledge_delivery_issue", { taskId, eventId }),
  acknowledgeChanges: (changeIds, checkIds = []) => invoke("acknowledge_changes", { changeIds, checkIds }),
  readReplies: (taskId, through) => invoke("read_replies", { taskId, through }),
  editInstruction: (taskId, eventId, revision, kind, text) => invoke("edit_instruction", { taskId, eventId, revision, kind, text }),
  withdrawInstruction: (taskId, eventId, revision) => invoke("withdraw_instruction", { taskId, eventId, revision }),
  messageTask: (taskId, message, { status, executor, sessionId, activeRun, blocker }, decision, guide) =>
    invoke("message_task", { taskId, message, target: { status, executor, sessionId, activeRun, blocker },
      decision: decision ?? null, guide: guide ?? null }),
  stopTask: (taskId) => invoke("stop_task", { taskId }),
  completeTask: (taskId, expectedReview) => invoke("complete_task", { taskId, expectedReview }),
  openInDesktop: (taskId) => invoke("open_in_desktop", { taskId }),
  updateSettings: (patch) => invoke("update_settings", { patch }),
  onboardingSay: (step, asked, text) => invoke("onboarding_say", { step, asked, text }),
  finishOnboarding: () => invoke("finish_onboarding"),
  saveWorkflow: (workflow) => invoke("save_workflow", { workflow }),
  resetWorkflow: () => invoke("reset_workflow"),
  setMode: (mode) => invoke("set_mode", { mode }),
  resizeMini: (width, height) => invoke("resize_mini", { width, height }),
  openUrl: (url) => openUrl(url),
  listen: (event, handler) => listen(event, (e) => handler(e.payload as never)),
  windowMode: () => (getCurrentWindow().label === "mini" ? "mini" : "full"),
};
