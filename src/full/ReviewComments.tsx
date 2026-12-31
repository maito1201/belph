import { Check, MessageSquare, Trash2 } from "lucide-react";
import { useLayoutEffect, useRef } from "react";
import { reviewStatus, type Note, type Submitted, type Target } from "./reviewNotes";
import type { Review } from "./useReview";

export function Editor({ target, draft, review }: { target: Target; draft?: Note; review: Review }) {
  const field = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const el = field.current!;
    el.focus({ preventScroll: true });
    el.setSelectionRange(el.value.length, el.value.length);
    el.parentElement?.scrollIntoView?.({ block: "nearest" });
  }, []);
  return <div className="diff-comment diff-editor">
    <textarea ref={field} rows={2} aria-label={target.label + "へのコメント"}
      placeholder="実行役への質問や修正指示" defaultValue={draft?.body ?? ""}
      onChange={e => review.write(target, e.target.value, draft)}
      onKeyDown={e => {
        if (e.nativeEvent.isComposing || e.keyCode === 229) return;
        if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          review.leave(true);
        }
      }} />
    <button type="button" className="link-btn" aria-label="入力を閉じる" title="入力を閉じる（Esc）"
      onClick={() => review.leave(true)}>閉じる</button>
    {draft && <button type="button" className="icon-btn diff-comment-remove" aria-label="コメントを削除" title="コメントを削除"
      onClick={() => review.remove(draft)}><Trash2 /></button>}
  </div>;
}

export function Receipt({ note, review }: { note: Submitted; review: Review }) {
  const status = reviewStatus(note, review.events);
  const delivered = status === "送信済み";
  const removable = delivered || status === "取り消し済み" || status === "送信時のコメント";
  return <div className="diff-comment diff-submitted">
    <span className="diff-delivery">{status}</span>
    <span className="diff-body-text">{note.body}</span>
    {removable && <button type="button" className="link-btn" disabled={review.state.sending} onClick={() => review.resolve(note)}>
      {delivered ? <><Check size={14} aria-hidden="true" />確認済みにする</> : "表示から外す"}
    </button>}
  </div>;
}

export function Detached({ review, awaitingApproval }: { review: Review; awaitingApproval: boolean }) {
  const { orphan, previous, moving, state } = review;
  if (!orphan.length && !previous.length) return null;
  return <section className="diff-detached" aria-label="以前のコメント">
    {orphan.length > 0 && <strong>
      {awaitingApproval ? "承認待ちのため送信できません。判断後に対象行を確認してください。"
        : moving ? "移動先の変更行を選んでください。" : review.scope ? "対象行を確認できません。新しい行を選んでください。" : "以前の実行への下書きです。"}
    </strong>}
    {orphan.map((n, i) => <div className="diff-unplaced" key={i}>
      <span className="diff-body-text"><span className="diff-delivery">{n.label}</span>{n.body}</span>
      {review.scope && <button type="button" className="link-btn" disabled={review.disabled}
        onClick={() => moving === n ? review.leave() : review.move(n)}>{moving === n ? "移動をやめる" : "行を選び直す"}</button>}
      <button type="button" className="link-btn" disabled={state.sending} onClick={() => review.remove(n)}>削除</button>
    </div>)}
    {previous.length > 0 && <details>
      <summary><MessageSquare size={14} aria-hidden="true"/>以前の行へのコメント {previous.length}件</summary>
      {previous.map((n, i) => <div key={i}><span>{n.label}</span><Receipt review={review} note={n}/></div>)}
    </details>}
  </section>;
}
