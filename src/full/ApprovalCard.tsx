import { ShieldAlert } from "lucide-react";
import { useState } from "react";
import type { BelphClient } from "../api/client";
import type { Approval, Task } from "../api/types";
import { approvalDetail } from "../lib/approval";
import { useAction } from "./useAction";
import "./board.css";

const REQUESTER: Record<string, string> = {
  secretary: "アシスタント",
  collector: "タスク収集",
  worker: "実行中のタスク",
};

export interface ApprovalCardProps {
  approval: Approval;
  task: Task | undefined;
  client: BelphClient;
}

/** Claude Code の設定で許可されていない操作の承認。許可/却下だけは直接押せる */
export default function ApprovalCard({ approval, task, client }: ApprovalCardProps) {
  const [rejecting, setRejecting] = useState(false);
  const [reason, setReason] = useState("");
  const { run, pending, error } = useAction();

  const decide = (allow: boolean) =>
    run(() => client.decideApproval(approval.id, allow, allow ? undefined : reason.trim() || undefined));

  const about = task
    ? `#${task.id} ${task.title}`
    : approval.taskId != null
      ? `#${approval.taskId}`
      : (REQUESTER[approval.requester] ?? approval.requester);

  return (
    <article className="appr" aria-label={`承認待ち: ${approval.summary}`}>
      <header className="appr-head">
        <ShieldAlert className="appr-icon" width={14} height={14} aria-hidden="true" />
        <span className="appr-label">承認待ち</span>
        <span className="appr-about" title={about}>
          {about}
        </span>
      </header>
      <code className="appr-summary">{approval.summary}</code>
      <details className="appr-detail">
        <summary>実行内容を表示</summary>
        <pre>{approvalDetail(approval)}</pre>
      </details>
      {rejecting ? (
        <form
          className="appr-reject"
          onSubmit={(e) => {
            e.preventDefault();
            void decide(false);
          }}
        >
          <input
            type="text"
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            placeholder="却下の理由（任意）"
            aria-label="却下の理由（任意）"
            autoFocus
          />
          <div className="appr-actions">
            <button type="button" className="btn btn-ghost btn-s" onClick={() => setRejecting(false)} aria-label="却下を取り消す">
              キャンセル
            </button>
            <button type="submit" className="btn btn-danger btn-s" disabled={pending} aria-label="却下する">
              却下する
            </button>
          </div>
        </form>
      ) : (
        <div className="appr-actions">
          <button
            type="button"
            className="btn btn-ghost btn-s"
            disabled={pending}
            onClick={() => setRejecting(true)}
            aria-label="却下"
          >
            却下
          </button>
          <button
            type="button"
            className="btn btn-primary btn-s"
            disabled={pending}
            onClick={() => void decide(true)}
            aria-label="許可"
          >
            許可
          </button>
        </div>
      )}
      {error && (
        <p className="inline-error" role="alert">
          送信に失敗しました: {error}
        </p>
      )}
    </article>
  );
}
