import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { ArrowRight, ShieldAlert } from "lucide-react";
import type { BelphClient } from "../api/client";
import type { Approval, Task } from "../api/types";
import { APPROVAL_ARM_MS, approvalPresentation } from "../lib/approval";
import { useApprovalDraft } from "./ReplyDrafts";
import PreviousDecision from "../components/PreviousDecision";
import "./board.css";

const REQUESTER: Record<string, string> = {
  secretary: "アシスタント",
  agent: "エージェント",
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
  switched?: boolean;
  guard?: boolean;
}

/** 別の依頼が解決しても、いま読んでいる対象とその下書きを維持する。 */
export function ApprovalQueue({ approvals, task, client, context, guard }: Pick<ApprovalCardProps, "task" | "client" | "context" | "guard"> & { approvals: Approval[] }) {
  const [selection, select] = useState({ id: approvals[0].id, switched: false, guard });
  const current = approvals.find(a => a.id === selection.id);
  if (!current) {
    select({ id: approvals[0].id, switched: true, guard: true });
    return null;
  }
  return <>
    <ApprovalCard key={current.id} approval={current} task={task} client={client} inDrawer={!!task}
      context={context} switched={selection.switched} guard={selection.guard} />
    {approvals.length > 1 && <section className="appr-waiting" aria-label="ほかの承認依頼">
      <h3>ほかの承認依頼 · {approvals.length - 1}件</h3>
      {approvals.filter(a => a !== current).map(a => {
        const info = approvalPresentation(a);
        return <button type="button" key={a.id} onClick={() => select({ id: a.id, switched: true, guard: false })}>
          <span>{!task && `${REQUESTER[a.requester] ?? a.requester} · `}{info.title}</span>
          <bdi dir="ltr">{info.git?.subject ?? info.access ?? info.target}</bdi>
          <ArrowRight size={14} aria-hidden />
        </button>;
      })}
    </section>}
  </>;
}

export default function ApprovalCard({ selected, context, count = 1, approval, task, client, onOpenTask,
  inDrawer, switched, guard }: ApprovalCardProps) {
  const info = approvalPresentation(approval, task);
  const { target, reason: purpose, command, git, repeatFile, details, structured } = info;
  const subject = git?.subject ?? info.access;
  const [repeat, setRepeat] = useState(false);
  const [comparison, setComparison] = useState<string>();
  const compare = !!info.compareReadId && comparison === info.compareReadId;
  const { run, pending, error, rejecting, reason, change } = useApprovalDraft(approval.id);
  const split = info.isFile ? Math.max(target.lastIndexOf("/"), target.lastIndexOf("\\")) + 1 : 0;
  const input = useRef<HTMLTextAreaElement>(null);
  const summary = useRef<HTMLElement>(null);
  const [armed, setArmed] = useState(!guard);
  useEffect(() => {
    if (!guard) return;
    const timer = setTimeout(() => setArmed(true), APPROVAL_ARM_MS);
    return () => clearTimeout(timer);
  }, [guard]);
  useLayoutEffect(() => {
    if (!switched) return;
    const body = summary.current?.closest(".drawer-body");
    if (!body) {
      if (document.activeElement === document.body) summary.current?.focus();
      return;
    }
    if (body.hasAttribute("hidden")) return;
    body.scrollTop = 0;
    summary.current?.focus({ preventScroll: true });
  }, [switched]);

  const decide = (allow: boolean) => {
    if (!armed || pending || (allow && rejecting) || (!allow && !rejecting)) return;
    void run(() => allow && repeatFile && repeat ? client.decideApproval(approval.id, true, undefined, true)
      : !allow && compare && reason.trim() ? client.decideApproval(approval.id, false, reason.trim(), false, comparison)
      : client.decideApproval(approval.id, allow, allow || !info.acceptsReason ? undefined : reason.trim() || undefined));
  };

  const about = task
    ? `#${task.id} ${task.title}`
    : approval.taskId != null
      ? `#${approval.taskId}`
      : (REQUESTER[approval.requester] ?? approval.requester);

  if (task && onOpenTask) {
    const pendingLabel = "承認待ち" + (count > 1 ? ` ${count}件` : "");
    const file = info.isFile && !subject;
    const name = split && split < target.length ? target.slice(split) : target;
    const operation = file || subject ? info.title + " · " + (subject ?? target) : target;
    return <article aria-label={"承認待ち: " + operation}>
      <button type="button" className="tcard approval-ticket" data-ticket={task.id} aria-current={selected || undefined}
        aria-label={selected ? about + "（承認待ち）" :
          [about + " の承認依頼を確認", operation, file && info.relation, file && info.scopeNote].filter(Boolean).join(" · ")}
        onClick={() => onOpenTask(task.id)}>
        <span className="tcard-meta">
          <span className="tcard-id num">#{task.id}</span>
          {!file && <span className="appr-label">{pendingLabel}</span>}
        </span>
        <span className="tcard-title">{task.title}</span>
        {!selected && <span className="approval-kind">
          {info.title} · {pendingLabel}
          {file && <bdi dir="ltr">{name}</bdi>}
        </span>}
        {file ? <>
          <span className="tcard-focus tcard-focus-needs_you file-request">
            <strong className="tcard-focus-text">{info.title}</strong>
            <bdi dir="ltr" className="file-target">
              {name !== target && <span>{target.slice(0, split)}</span>}
              <strong>{name}</strong>
            </bdi>
          </span>
          {(info.relation || info.scopeNote) && <span className="tcard-sub">
            {info.relation}
            {info.scopeNote && <span className="file-scope">再読み込みは許可済み</span>}
          </span>}
        </> : <span className={"tcard-focus tcard-focus-needs_you" + (subject ? "" : " is-mono")}>
          <bdi dir="ltr" className="tcard-focus-text">{subject ? info.title : target}</bdi>
        </span>}
        {subject && <bdi className="tcard-sub" dir="ltr">{subject}</bdi>}
        {!selected && <span className="tcard-answer">{file ? pendingLabel : "操作を確認"}<ArrowRight size={13} aria-hidden="true" /></span>}
      </button>
    </article>;
  }

  return (
    <article className="appr" aria-label={`承認待ち: ${target}`} data-switch={switched || undefined}>
      {!inDrawer && <header className="appr-head">
        <ShieldAlert className="appr-icon" width={14} height={14} aria-hidden="true" />
        <span className="appr-label">承認待ち</span>
        <span className="appr-about">{about}</span>
      </header>}
      <div className="appr-operation" data-subject={subject ? "" : undefined}>
        <strong>{info.previous && "今回は"}{info.title}</strong>
        {info.relation && <span className="appr-relation">{info.relation}</span>}
        {subject && <>
          <bdi className="appr-subject" dir="ltr">{subject}</bdi>
          {git?.detail && <bdi className="appr-change" dir="ltr">{git.detail}</bdi>}
          {purpose && <div className="appr-purpose">{purpose}</div>}
        </>}
      </div>
      <code className="appr-summary" dir="ltr" tabIndex={-1} ref={summary}>{split && split < target.length
        ? <><span>{target.slice(0, split)}</span><strong>{target.slice(split)}</strong></> : target}</code>
      {structured && command && command !== target && <code className="appr-summary" dir="ltr">{command}</code>}
      {info.plannedReason && <div className="appr-purpose appr-plan"><span>実行役</span>{info.plannedReason}</div>}
      {!subject && purpose && <div className="appr-purpose">{purpose}</div>}
      {info.cwd && <div className="appr-location">作業フォルダー <bdi dir="ltr">{info.cwd}</bdi></div>}
      {info.paths && <div className="appr-location">指定パス {info.paths.map(p => <bdi dir="ltr" key={p}>{p}</bdi>)}</div>}
      {info.scopeNote ? <div className="appr-scope-note">{info.scopeNote}</div> : info.previous
        ? <PreviousDecision data={info} />
        : info.prior && <div className="appr-prior">このチケットで同じパスを許可 {info.prior.allowed}回 · 却下 {info.prior.denied}回</div>}
      {details && (!info.showOriginal || info.access ? <details className="appr-detail">
        <summary>依頼の原文</summary>
        {info.relation && <p>記載パスのみを比較しています。リンク先やコマンドの影響範囲は未確認です。</p>}
        <pre dir="ltr">{details}</pre>
      </details> : <pre className="appr-raw" dir="ltr">{details}</pre>)}
      {!info.isFile && context}
      {repeatFile && !rejecting && <div className="appr-read">
        <label><input type="checkbox" checked={repeat} disabled={pending}
          onChange={(e) => setRepeat(e.target.checked)} />今回の実行中、このファイルの再読み込みも許可</label>
        {repeat && <small>内容が更新されても対象です。別ファイルや書き込みは含みません。停止・再開で解除されます。</small>}
      </div>}
      <div className="appr-reject">
        {info.acceptsReason && <textarea ref={input} className="appr-reason" rows={1} disabled={pending} value={reason}
          placeholder="却下の理由や代わりの指示（任意）" aria-label="却下の理由（任意）"
          onChange={e => {
            setRepeat(false);
            if (!e.target.value.trim()) setComparison(undefined);
            change({ reason: e.target.value, rejecting: true });
          }}
          onKeyDown={e => {
            if (e.key === "Enter" && e.ctrlKey && !e.nativeEvent.isComposing && reason.trim()) {
              e.preventDefault();
              decide(false);
            }
          }} />}
        {rejecting && task?.executor === "background" && reason.trim() && (
          <p className="appr-detail">却下はすぐに反映します。指示の送信には時間がかかる場合があります。</p>
        )}
        {rejecting && reason.trim() && info.compareReadId && (
          <label className="appr-compare">
            <input type="checkbox" checked={compare} disabled={pending}
              onChange={e => setComparison(e.target.checked ? info.compareReadId : undefined)} />
            却下時と完了報告時にファイルを読み、実行役の参照した本文も比較（8 MiB以下）
          </label>
        )}
        {rejecting ? (
          <div className="appr-actions">
            <button type="button" className="btn btn-ghost btn-s" disabled={pending}
              onClick={() => { setComparison(undefined); change({ rejecting: false, reason: "" }); }} aria-label="却下を取り消す">キャンセル</button>
            <button type="button" className="btn btn-danger btn-s" disabled={pending || !armed} onClick={() => decide(false)}>
              {reason.trim() ? "却下して送信" : "却下する"}
            </button>
          </div>
        ) : (
          <div className="appr-actions">
            <button type="button" className="btn btn-ghost btn-s" disabled={pending}
              onClick={() => { setRepeat(false); change({ rejecting: true }); input.current?.focus(); }}>却下</button>
            <button type="button" className="btn btn-primary btn-s" disabled={pending || !armed} onClick={() => decide(true)}>
              {repeatFile && repeat ? "再読み込みも許可" : info.scope ? `${info.scope}だけ許可` : "今回だけ許可"}
            </button>
          </div>
        )}
      </div>
      {error && <p className="inline-error" role="alert">送信に失敗しました: {error}</p>}
    </article>
  );
}
