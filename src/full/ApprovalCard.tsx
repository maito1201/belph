import type { ReactNode } from "react";
import { ArrowRight, ShieldAlert } from "lucide-react";
import type { BelphClient } from "../api/client";
import type { Approval, Task } from "../api/types";
import { approvalDetail, approvalWorkspace } from "../lib/approval";
import { useApprovalDraft } from "./ReplyDrafts";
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
  onOpenTask?(id: number): void;
  inDrawer?: boolean;
  context?: ReactNode;
  selected?: boolean;
  count?: number;
}

/** Claude Code の設定で許可されていない操作の承認。チケットに紐付く場合は詳細から判断する */
export default function ApprovalCard({ selected, context, count = 1, approval, task, client, onOpenTask, inDrawer }: ApprovalCardProps) {
  const cwd = approvalWorkspace(approval);
  const file = cwd && approval.taskId != null && approval.input && typeof approval.input === "object"
    && "belphRepeatRead" in approval.input && typeof approval.input.belphRepeatRead === "string"
    ? approval.input.belphRepeatRead : null;
  const { run, pending, error, repeat, rejecting, reason, change } = useApprovalDraft(approval.id);

  const decide = (allow: boolean) =>
    run(() => allow && file && repeat ? client.decideApproval(approval.id, true, undefined, true)
      : client.decideApproval(approval.id, allow, allow ? undefined : reason.trim() || undefined));

  const about = task
    ? `#${task.id} ${task.title}`
    : approval.taskId != null
      ? `#${approval.taskId}`
      : (REQUESTER[approval.requester] ?? approval.requester);

  if (task && onOpenTask) {
    return <article aria-label={`承認待ち: ${approval.summary}`}>
      <button type="button" className="tcard approval-ticket" data-ticket={task.id} aria-current={selected || undefined}
        aria-label={`${about} の承認依頼を確認`} onClick={() => onOpenTask(task.id)}>
        <span className="tcard-meta">
          <span className="tcard-id num">#{task.id}</span>
          <span className="appr-label">承認待ち{count > 1 && ` ${count}件`}</span>
        </span>
        <span className="tcard-title">{task.title}</span>
        <span className="tcard-focus tcard-focus-needs_you is-mono">
          <span className="tcard-focus-text">{approval.summary}</span>
        </span>
        <span className="tcard-answer">操作を確認<ArrowRight size={13} aria-hidden="true" /></span>
      </button>
    </article>;
  }

  return (
    <article className="appr" aria-label={`承認待ち: ${approval.summary}`}>
      {!inDrawer && <header className="appr-head">
        <ShieldAlert className="appr-icon" width={14} height={14} aria-hidden="true" />
        <span className="appr-label">承認待ち</span>
        <span className="appr-about" title={about}>{about}</span>
      </header>}
      <code className="appr-summary">{approval.summary}</code>
      {cwd && <div className="appr-detail" style={{ overflowWrap: "anywhere" }}>作業フォルダー <bdi>{cwd}</bdi></div>}
      <details className="appr-detail">
        <summary>実行内容を表示</summary>
        <pre>{approvalDetail(approval)}</pre>
      </details>
      {context}
      {file && !rejecting && <div className="appr-read">
        <span>読み取り対象</span>
        <bdi dir="ltr">{file}</bdi>
        <label><input type="checkbox" checked={repeat} disabled={pending}
          onChange={(e) => change({ repeat: e.target.checked })} />今回の実行中、このファイルの再読み込みも許可</label>
        {repeat && <small>内容が更新されても対象です。別ファイルや書き込みは含みません。停止・再開で解除されます。</small>}
      </div>}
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
            disabled={pending}
            value={reason}
            onChange={(e) => change({ reason: e.target.value })}
            placeholder="却下の理由や代わりの進め方（任意）"
            aria-label="却下の理由（任意）"
            autoFocus
          />
          {task?.executor === "background" && (
            <p className="appr-detail">却下はすぐに反映します。OpenCode・Codex には承認待ちが解消したら理由を送ります。直接送れない場合は次の報告時に渡します。</p>
          )}
          <div className="appr-actions">
            <button type="button" className="btn btn-ghost btn-s" disabled={pending} onClick={() => change({ rejecting: false })} aria-label="却下を取り消す">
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
            onClick={() => change({ repeat: false, rejecting: true })}
            aria-label="却下"
          >
            却下
          </button>
          <button
            type="button"
            className="btn btn-primary btn-s"
            disabled={pending}
            onClick={() => void decide(true)}
            aria-label={file && repeat ? "再読み込みも許可" : "許可"}
          >
            {file && repeat ? "再読み込みも許可" : "許可"}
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
