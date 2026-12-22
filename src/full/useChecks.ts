import { useEffect, useState } from "react";
import type { BelphClient } from "../api/client";
import type { ChecksView, Snapshot } from "../api/types";

/**
 * 受け入れ要件の結果。新しいスナップショットが届くたびに読み直す（読み込み中・読めない時は null。その間、項目は未確認として出る）。
 * 断られた提出やレビューの結果はチケットの更新時刻を変えないことがあるので、チケットの変化ではなくスナップショットで読み直す
 */
export function useChecks(client: BelphClient, snapshot: Snapshot | null): ChecksView | null {
  const [view, setView] = useState<ChecksView | null>(null);
  useEffect(() => {
    let alive = true;
    client.getChecks().then(
      (v) => alive && setView(v),
      () => undefined,
    );
    return () => {
      alive = false;
    };
  }, [client, snapshot]);
  return view;
}
