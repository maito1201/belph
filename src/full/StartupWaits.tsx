import type { Snapshot } from "../api/types";
import { startupProblems } from "../lib/overview";
import { compareOpen } from "./board";

const labels = { agent: "実行役", workspace: "作業フォルダー", pstack: "pstack" };

export default function StartupWaits({ snapshot, onOpenTask, onSettings }: {
  snapshot: Snapshot;
  onOpenTask(id: number): void;
  onSettings(): void;
}) {
  const groups = startupProblems(snapshot);
  const count = groups.reduce((sum, g) => sum + g.tasks.length, 0);
  return (
    <details className="startup-waits">
      <summary>
        <strong>起動待ち {count}件</strong>
        {Array.from(new Set(groups.map(g => labels[g.cause]))).join("・")}
        <span>復旧後に自動で再開</span>
      </summary>
      <div>
        {groups.map(({ cause, reason, tasks }) => (
          <section key={cause + reason} aria-label={`${labels[cause]}で起動待ち ${tasks.length}件`}>
            <strong>{labels[cause]} · {tasks.length}件</strong>
            <p>{reason}</p>
            {tasks.sort(compareOpen).map(t => (
              <button key={t.id} type="button" className="link-btn" onClick={() => onOpenTask(t.id)}>
                #{t.id} {t.title} の詳細
              </button>
            ))}
          </section>
        ))}
        <p>予約は残っています。再開を止めるにはチケットの詳細を開いてください。</p>
        {groups.some(g => g.cause !== "workspace") && (
          <button type="button" className="btn btn-s" aria-haspopup="dialog" onClick={onSettings}>実行役と pstack の設定を開く</button>
        )}
      </div>
    </details>
  );
}
