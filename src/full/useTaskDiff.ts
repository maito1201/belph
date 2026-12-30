import { useCallback, useEffect, useState } from "react";
import type { BelphClient } from "../api/client";
import type { TaskDiff } from "../api/types";
import { errorText } from "./board";

export interface TaskDiffView {
  diff: TaskDiff | null;
  error: string | null;
  /** このチケットの差分を1度でも読み終えたか */
  loaded: boolean;
  /** 読み込み中（前に読んだ差分は持っていれば返し続ける） */
  loading: boolean;
  refresh(): void;
}

interface DiffState {
  key: string;
  taskId: number;
  diff: TaskDiff | null;
  error: string | null;
}

/** チケットの変更したコードを読み込む。チケットが更新されたら（版が変わったら）読み直す */
export function useTaskDiff(client: BelphClient, taskId: number, version: string): TaskDiffView {
  const [tick, setTick] = useState(0);
  const requestKey = `${taskId}|${version}|${tick}`;
  const [state, setState] = useState<DiffState | null>(null);

  useEffect(() => {
    let alive = true;
    const key = requestKey;
    client.getTaskDiff(taskId).then(
      (diff) => {
        if (alive) setState({ key, taskId, diff, error: null });
      },
      (e) => {
        if (alive) setState({ key, taskId, diff: null, error: errorText(e) });
      },
    );
    return () => {
      alive = false;
    };
  }, [client, taskId, requestKey]);

  const refresh = useCallback(() => setTick((n) => n + 1), []);
  // レビューを読んでいる途中の再取得では本文を残す。詳細側では loading 中の古い入口を隠す。
  const current = state?.taskId === taskId && (!state.diff || state.diff.taskId === taskId) ? state : null;
  return {
    diff: current?.diff ?? null,
    error: current?.error ?? null,
    loaded: current !== null,
    loading: state?.key !== requestKey,
    refresh,
  };
}
