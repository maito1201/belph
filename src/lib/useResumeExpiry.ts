import { useEffect, useReducer } from "react";
import type { Snapshot } from "../api/types";
import { resumeWindow, taskResumeWindow } from "./rateLimit";

/** 再起動後に提供元の通知が来なくても、停止時の予定を過ぎたら表示を更新する。 */
export function useResumeExpiry(snapshot: Snapshot | null) {
  const [tick, refresh] = useReducer(n => n + 1, 0);
  const engine = snapshot?.engine;
  const tasks = snapshot?.tasks;
  useEffect(() => {
    if (!tasks || !engine || engine.rateLimitUtilization != null || resumeWindow(engine) != null) return;
    const now = Date.now();
    let next = Infinity;
    for (const task of tasks) {
      const at = taskResumeWindow(engine, task, now);
      if (typeof at === "number") next = Math.min(next, at * 1000);
    }
    if (!Number.isFinite(next)) return;
    const timer = setTimeout(refresh, Math.min(next - now, 2_147_483_647));
    return () => clearTimeout(timer);
  }, [tasks, engine, tick]);
}
