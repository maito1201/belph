import type { EngineState, Task } from "../api/types";

export type ResumeWindow = number | "unknown";

export function resumeWindow(engine: EngineState): ResumeWindow | undefined {
  if (engine.resumeAtLimitUnknown) return "unknown";
  if (engine.resumeAtLimit == null) return undefined;
  return Number.isFinite(new Date(engine.resumeAtLimit * 1000).getTime()) ? engine.resumeAtLimit : "unknown";
}

/** 再起動後の無観測時だけ、同じ停止で確認した上限と更新時刻を個別予約に使う。 */
export function taskResumeWindow(engine: EngineState, task: Task, now = Date.now()): ResumeWindow | undefined {
  const live = resumeWindow(engine);
  if (live != null || engine.rateLimitUtilization != null) return live;
  if (!task.canScheduleResume || !task.sessionId || task.resumeOnceAt) return undefined;
  if (task.resumeLimitAtUnknown) return "unknown";
  const saved = task.resumeLimitAt;
  if (saved != null && Number.isSafeInteger(saved) && saved * 1000 > now && Number.isFinite(new Date(saved * 1000).getTime())) {
    return saved;
  }
}

export function scheduledResume(task: Task) {
  return task.status === "needs_you" && task.executor === "background" && task.source !== "pr_gate"
    && !task.queued && !task.retryAt && !task.brief?.choices.length && pausedByProvider(task.needs ?? "")
    && task.resumeOnceAt && Number.isFinite(Date.parse(task.resumeOnceAt)) ? task.resumeOnceAt : undefined;
}

/** Rust の provider_throttled と同じ条件で、旧版が保存した停止理由を判定する。 */
export function providerThrottled(error: string) {
  return (error.includes("OpenCode のモデル提供元が現在利用を制限しています。時間をおいて再試行するか、設定で利用可能なモデルを選んでください。")
    || /too many requests|rate[ _]limit|(?:^|[\s:(),])429(?:$|[\s:(),])/i.test(error))
    && !/quota|billing|credit|unauthorized|forbidden|permission denied|invalid[ _]api[ _]key/i.test(error);
}

export function pausedByProvider(text: string) {
  const notice = text.trim();
  const prefix = "エラーで止まりました: ";
  return notice.startsWith("実行役の利用制限で止まりました。")
    || (notice.startsWith(prefix) && providerThrottled(notice.slice(prefix.length)));
}
