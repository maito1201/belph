import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { BelphClient } from "./client";

export const tauriClient: BelphClient = {
  getSnapshot: () => invoke("get_snapshot"),
  getAgentModels: (provider) => invoke("get_agent_models", { provider }),
  checkAgentModel: (provider) => invoke("check_agent_model", { provider }),
  sendChat: (text) => invoke("send_chat", { text }),
  decideApproval: (id, allow, message) => invoke("decide_approval", { id, allow, message: message ?? null }),
  getTaskEvents: (taskId) => invoke("get_task_events", { taskId }),
  getChecks: () => invoke("get_checks"),
  getAutomationRuns: () => invoke("get_automation_runs"),
  setTaskPlan: (taskId, plan) => invoke("set_task_plan", { taskId, plan }),
  moveTask: (taskId, beforeId) => invoke("move_task", { taskId, beforeId }),
  stopTask: (taskId) => invoke("stop_task", { taskId }),
  completeTask: (taskId) => invoke("complete_task", { taskId }),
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
