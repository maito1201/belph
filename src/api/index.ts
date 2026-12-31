import type { BelphClient } from "./client";
import { createMockClient, demoFactoryTasks, demoFirstRun, demoSnapshot, demoWorkspaceTicket } from "./mockClient";
import { playDemoEngine } from "./demoRuns";
import { tauriClient } from "./tauriClient";

const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/** Tauri 上なら本物、ブラウザ（vite dev 単体）ならデモデータで動くモック。?mode=mini でミニ表示、?onboarding=setup で初期設定から */
export const client: BelphClient = inTauri ? tauriClient : demoClient();

function demoClient(): BelphClient {
  const s = browserDemo();
  const { ticket, workspace } = demoWorkspaceTicket();
  if (s.settings.onboardingDone) s.tasks.push(ticket);
  const c = createMockClient(s);
  c.workspaces.set(ticket.id, workspace);
  playDemoEngine(c);
  return c;
}

/** ブラウザ単体の確認用: PR ビューにも PR が並ぶようにする */
function browserDemo() {
  const s = demoSnapshot();
  s.tasks = [...s.tasks, ...demoFactoryTasks()];
  return new URLSearchParams(location.search).get("onboarding") === "setup" ? demoFirstRun(s) : s;
}
