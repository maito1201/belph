import { useEffect, useEffectEvent, useState } from "react";
import type { BelphClient } from "../api/client";

// フル表示は隠れている間も生きている。初回の購読前に届いたクリックも一度だけ取り出す。
export function useTicketRequest(client: BelphClient, ready: boolean, open: (id: number) => void) {
  const [pending, setPending] = useState<number | null>(null);
  const show = useEffectEvent(open);

  useEffect(() => {
    let active = true;
    let next = Promise.resolve();
    const read = () => {
      next = next.then(async () => {
        if (!active) return;
        const id = await client.takeTicketRequest();
        if (active && id != null) setPending(id);
      }).catch(error => console.error("takeTicketRequest failed", error));
    };
    const listener = client.listen("ticket-requested", read);
    void listener.then(read);
    return () => {
      active = false;
      void listener.then(stop => stop());
    };
  }, [client]);

  useEffect(() => {
    if (pending == null || !ready) return;
    // モーダルや段階編集を閉じるまで、保存していない入力とフォーカスを維持する。
    let active = true;
    const observer = new MutationObserver(enter);
    function enter() {
      if (!active || pending == null || document.querySelector("dialog[open], .drawer-planning")) return;
      observer.disconnect();
      active = false;
      setPending(null);
      show(pending);
    }
    observer.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["open"] });
    queueMicrotask(enter);
    return () => {
      active = false;
      observer.disconnect();
    };
  }, [ready, pending]);
}
