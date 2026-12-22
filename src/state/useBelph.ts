// バックエンドの状態を購読する共通フック。full と mini の両方で使う。

import { useEffect, useState } from "react";
import type { BelphClient } from "../api/client";
import type { Snapshot, Toast } from "../api/types";

export interface BelphState {
  snapshot: Snapshot | null;
  /** 秘書が書いている途中の文章 */
  streaming: string;
  /** 直近の節目の知らせ（古い順、最大5件） */
  toasts: (Toast & { key: number })[];
  dismissToast(key: number): void;
}

export function useBelph(client: BelphClient): BelphState {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [streaming, setStreaming] = useState("");
  const [toasts, setToasts] = useState<(Toast & { key: number })[]>([]);

  useEffect(() => {
    let alive = true;
    const unlistens: Promise<() => void>[] = [];
    let toastKey = 0;
    // 最初の snapshot が届く前のイベントは当てる先が無い。その時は snapshot を取り直して取りこぼさない
    let loaded = false;
    let missed = false;
    const patch = (f: (s: Snapshot) => Snapshot) => {
      if (!loaded) missed = true;
      setSnapshot((s) => (s ? f(s) : s));
    };

    unlistens.push(client.listen("tasks-changed", (tasks) => patch((s) => ({ ...s, tasks }))));
    unlistens.push(client.listen("approvals-changed", (approvals) => patch((s) => ({ ...s, approvals }))));
    unlistens.push(
      client.listen("chat-message", (m) =>
        patch((s) => (s.chat.some((c) => c.id === m.id) ? s : { ...s, chat: [...s.chat, m].slice(-200) })),
      ),
    );
    unlistens.push(client.listen("chat-stream", ({ text }) => setStreaming(text)));
    unlistens.push(client.listen("sessions-changed", (sessions) => patch((s) => ({ ...s, sessions }))));
    unlistens.push(client.listen("settings-changed", (settings) => patch((s) => ({ ...s, settings }))));
    unlistens.push(client.listen("engine-changed", (engine) => patch((s) => ({ ...s, engine }))));
    unlistens.push(client.listen("workflow-changed", (workflow) => patch((s) => ({ ...s, workflow }))));
    unlistens.push(
      client.listen("toast", (t) => setToasts((list) => [...list, { ...t, key: ++toastKey }].slice(-5))),
    );

    const load = (): Promise<void> =>
      client.getSnapshot().then((s) => {
        if (!alive) return;
        setSnapshot(s);
        loaded = true;
        if (missed) {
          missed = false;
          return load();
        }
      });
    load().catch((e) => console.error("getSnapshot failed", e));

    return () => {
      alive = false;
      unlistens.forEach((p) => p.then((u) => u()));
    };
  }, [client]);

  return {
    snapshot,
    streaming,
    toasts,
    dismissToast: (key) => setToasts((list) => list.filter((t) => t.key !== key)),
  };
}
