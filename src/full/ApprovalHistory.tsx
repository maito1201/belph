import type { Approval, TaskEvent } from "../api/types";
import { approvalPresentation } from "../lib/approval";

/** 実行結果と同様に、判断が届いた申請は1行で読む。順番・要約・時刻では推定しない。 */
export function visibleOperations(events: TaskEvent[]) {
  const paired = new Set(events.map(e => e.toolStartId).filter(id => id != null));
  const decisions = new Set(events.flatMap(e =>
    e.kind === "approval" && e.approvalDecision === true && e.approval?.id && e.approval.taskId === e.taskId &&
    (e.approval.status === "allowed" || e.approval.status === "denied") ? [e.taskId + "/" + e.approval.id] : []));
  return events.filter(e => {
    if (e.kind === "tool" && paired.has(e.id)) return false;
    if (e.kind === "approval" && e.approvalDecision === false && e.approval?.taskId === e.taskId &&
        decisions.has(e.taskId + "/" + e.approval.id)) return false;
    return true;
  }).reverse();
}

// 下端で開いたとき、開いた見出しと直後の内容を同時に見せる。
export function revealHistory(panel: HTMLDetailsElement) {
  if (!panel.open) return;
  const body = panel.closest(".drawer-body");
  if (!body) return;
  const preview = panel.querySelector(":scope > .timeline > li:nth-child(2)") ?? panel;
  if (preview.getBoundingClientRect().bottom > body.getBoundingClientRect().bottom) {
    panel.scrollIntoView?.({ block: "start", inline: "nearest" });
  }
  // 末尾では移動が止まり、ひとつ上の見出しが途中で切れることがある。
  // 開いた内容が収まる範囲だけ戻し、見出しの先頭に揃える。
  const frame = body.getBoundingClientRect();
  for (const summary of body.querySelectorAll(".drawer-more > summary")) {
    const rect = summary.getBoundingClientRect();
    if (rect.top < frame.top && rect.bottom > frame.top) {
      const shift = Math.ceil(frame.top - rect.top);
      if (preview.getBoundingClientRect().bottom + shift <= frame.bottom) body.scrollTop -= shift;
      break;
    }
  }
}

export function ApprovalHistory({ approval, decision, text }: { approval: Approval; decision: boolean; text: string }) {
  const info = approvalPresentation(approval);
  const message = decision && text.startsWith("却下: ") ? text.slice(4) : null;
  const outcome = decision ? message ? "却下" : text : approval.status === "expired" ? "期限切れ" : "申請";
  const title = info.git?.title ?? (info.structured ? info.title : approval.toolName);
  const target = info.git?.subject ?? info.target;
  const command = info.structured ? info.command : undefined;
  const multiline = command && (command.length > 78 || command.includes("\n"));
  const headline = <>
    <strong>{outcome}</strong>{title}
    {multiline && !info.git
      ? <span className="ev-target">{command.split("\n").length}行{info.cwd && <> · <bdi dir="ltr">{info.cwd}</bdi></>}</span>
      : target !== title && <bdi className="ev-target" dir="ltr">{target}</bdi>}
  </>;
  return <div className="ev-text ev-decision">
    {command && (info.git || multiline || command !== target)
      ? <details onToggle={event => revealHistory(event.currentTarget)}>
          <summary><span className="ev-action">{headline}</span></summary>
          {info.git?.detail && <bdi className="ev-target" dir="ltr">{info.git.detail}</bdi>}
          {info.cwd && (!multiline || info.git) && <span className="ev-target">作業フォルダー{"\u3000"}<bdi dir="ltr">{info.cwd}</bdi></span>}
          <pre dir="ltr">{command}</pre>
        </details>
      : headline}
    {message && <p className="ev-message">{message}</p>}
  </div>;
}
