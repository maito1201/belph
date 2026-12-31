import { useCallback, useState } from "react";
import { errorText } from "./board";

/** ボタン操作の実行中フラグと失敗理由。失敗は画面に出す（握り潰さない） */
export function useAction() {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = useCallback(async (f: () => Promise<unknown>): Promise<boolean> => {
    setPending(true);
    setError(null);
    try {
      await f();
      return true;
    } catch (e) {
      console.error(e);
      setError(errorText(e));
      return false;
    } finally {
      setPending(false);
    }
  }, []);
  return { run, pending, error, clearError: () => setError(null) };
}
