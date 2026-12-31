import { FileCode2, FileDiff, FileImage, FileMinus2, FilePlus2, FileSymlink, MessageSquare, MessageSquarePlus, RefreshCw, Send, X } from "lucide-react";
import { Fragment, useLayoutEffect, useRef } from "react";
import type { DiffFile, DiffHunk, DiffLine } from "../api/types";
import { DIFF_STATUS_LABEL, diffEmptyMessage, fileStatsLabel, reference } from "./diff";
import { Detached, Editor, Receipt } from "./ReviewComments";
import { matches, targetOf } from "./reviewNotes";
import { useReview, type Review, type ReviewProps } from "./useReview";
import "./diff.css";

export interface DiffReviewProps extends ReviewProps {
  awaitingApproval: boolean;
  onClose(): void;
}

const lineSign = (kind: string) => (kind === "add" ? "+" : kind === "del" ? "−" : kind === "meta" ? "\\" : " ");

function FileName({ file }: { file: DiffFile }) {
  const Icon = file.binary ? FileImage : file.status === "added" ? FilePlus2 : file.status === "deleted" ? FileMinus2
    : file.status === "renamed" || file.status === "copied" ? FileSymlink : FileCode2;
  const start = file.path.lastIndexOf("/") + 1;
  return <>
    <Icon size={16} className={`diff-status diff-status-${file.status}`} aria-hidden="true" />
    <span className="diff-file-btn-path">
      <span className="diff-path">
        {start > 0 && <span>{file.path.slice(0, start)}</span>}
        <strong>{file.path.slice(start)}</strong>
      </span>
      {file.oldPath && <span className="diff-file-old">{file.oldPath} から</span>}
    </span>
  </>;
}

function HunkView({ hunk, file, review, first }: { hunk: DiffHunk; file: DiffFile; review: Review; first?: DiffLine }) {
  return (
    <div className="diff-hunk" role="group" aria-label={hunk.header}>
      <div className="diff-hunk-head mono">{hunk.header}</div>
      <div className="diff-lines">
        {hunk.lines.map((line, i) => {
          const { state, scope, editor, moving } = review;
          const target = scope && targetOf(file, line, scope);
          const draft = state.drafts.find(n => n.scope === scope && matches(n, file, line));
          const active = target && editor?.target.scope === scope && matches(editor.target, file, line);
          const receipts = state.submitted.filter(n => matches(n, file, line));
          return <Fragment key={i}>
            <div className={`diff-line diff-line-${line.kind}${active ? " is-writing" : ""}`}>
              {target && (draft || active || !review.disabled || state.sending) && (
                <button type="button" className="diff-ask" tabIndex={first === line ? 0 : -1}
                  disabled={review.disabled || (!!moving && !!draft)}
                  aria-label={target.label + (moving ? "に移動" : draft ? "へのコメントを編集" : "について実行役に質問")}
                  aria-keyshortcuts="c"
                  title={moving ? "この行に移動" : draft ? "コメントを編集" : "この行について実行役に質問（C）"}
                  onClick={e => review.edit(target, e.currentTarget, draft)}>
                  <MessageSquarePlus size={15} aria-hidden="true" />
                </button>
              )}
              <span className="diff-no num" aria-hidden="true">{line.oldLine}</span>
              <span className="diff-no num" aria-hidden="true">{line.newLine}</span>
              <span className="diff-sign" aria-hidden="true">
                {lineSign(line.kind)}
              </span>
              <span className="diff-code mono">{line.text}</span>
            </div>
            {target && active ? <Editor review={review} target={target} draft={draft} />
              : target && draft && <button type="button" className="diff-comment diff-draft" disabled={review.disabled || !!moving}
                onClick={e => {
                  const row = e.currentTarget.previousElementSibling?.querySelector<HTMLButtonElement>(".diff-ask");
                  if (row) review.edit(target, row, draft);
                }}><MessageSquare aria-hidden="true" size={15} /><span className="diff-body-text">{draft.body}</span></button>}
            {receipts.map((note, index) => <Receipt key={index} review={review} note={note} />)}
          </Fragment>;
        })}
      </div>
    </div>
  );
}

function FileView({ file, truncated, review }: { file: DiffFile; truncated: boolean; review: Review }) {
  // 変更が何千行あっても Tab は1回。変更行の間は上下キーで移動する。
  const first = file.hunks.flatMap(h => h.lines).find(line => reference(file, line));
  return (
    <section className="diff-file-view" aria-label={`${file.path} の差分`} onKeyDown={event => {
      if (event.nativeEvent.isComposing || event.keyCode === 229 || event.ctrlKey || event.metaKey || event.altKey) return;
      if (event.key.toLowerCase() === "c" && event.target instanceof HTMLButtonElement && event.target.matches(".diff-ask")) {
        event.preventDefault();
        event.target.click();
        return;
      }
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      if (!(event.target instanceof HTMLButtonElement)) return;
      const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>(".diff-ask"));
      const index = items.indexOf(event.target);
      if (index < 0) return;
      event.preventDefault();
      items[index + (event.key === "ArrowDown" ? 1 : -1)]?.focus();
    }}>
      <div className="diff-file-body">
        {file.binary ? (
          <p className="diff-note">バイナリファイルのため、変更の内容は表示しません。</p>
        ) : file.hunks.length === 0 ? (
          <p className="diff-note">
            {truncated ? "変更が多いため、このファイルの本文は省略しています。" : "行の変更はありません（名前やモードの変更など）。"}
          </p>
        ) : (
          file.hunks.map((hunk, i) => <HunkView key={`${hunk.header}-${i}`} hunk={hunk} file={file} review={review} first={first} />)
        )}
      </div>
    </section>
  );
}

export default function DiffReview(props: DiffReviewProps) {
  const { task, changes, awaitingApproval, onClose } = props;
  const { diff, error, loaded, loading, refresh } = changes;
  const review = useReview(props);
  const { selected, drafts, submitted, sending, positions } = review.state;
  const main = useRef<HTMLDivElement>(null);
  const modal = useRef<HTMLDialogElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);

  useLayoutEffect(() => {
    const dialog = modal.current!;
    if (dialog.showModal) dialog.showModal();
    else dialog.open = true;
    heading.current?.focus();
    return () => dialog.close?.();
  }, []);

  const title = diff?.sharedWorktree ? "共有フォルダーの変更" : "変更したコード";
  const ready = diff?.state === "ready";
  const files = ready ? diff.files : [];
  const active = files.find((f) => f.path === selected) ?? files.find(f => f.additions || f.deletions) ?? files[0];
  // 閉じた dialog は高さがゼロ。開いた後に読み位置を戻し、閉じる前に記録する。
  const path = active?.path;
  const fileList = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    fileList.current?.querySelector('[aria-current="true"]')?.scrollIntoView?.({ block: "nearest" });
  }, [path]);
  useLayoutEffect(() => {
    if (path && main.current) main.current.scrollTop = positions?.get(path) ?? 0;
  }, [path, positions]);

  const stateMessage = diff && !ready ? (diff.message ?? diffEmptyMessage(diff.state)) : null;

  return (
    <dialog className="diff-scrim" ref={modal} aria-label={`#${task.id} ${task.title} の${title}`}
      onClick={e => { if (e.target === e.currentTarget) onClose(); }}
      onKeyDown={e => {
        if (e.key !== "Escape" || e.nativeEvent.isComposing || e.keyCode === 229) return;
        e.preventDefault();
        e.stopPropagation();
        if (review.moving) review.leave();
        else onClose();
      }}
      onCancel={e => { e.preventDefault(); onClose(); }}>
      <div className="diff-review">
        <header className="diff-head">
          <div className="diff-head-title">
            <FileDiff width={16} height={16} aria-hidden="true" />
            <h2 tabIndex={-1} ref={heading} title={diff?.repoRoot ?? undefined}>
              #{task.id} {task.title}
            </h2>
            {ready && files.length > 1 && !drafts.length && <span className="num">{files.length} ファイル · +{diff.additions} −{diff.deletions}</span>}
            {ready && diff.live && !diff.sharedWorktree &&
              <span className="diff-live">{awaitingApproval ? "承認待ちの変更" : "実行中の変更"}</span>}
          </div>
          <div className="diff-head-actions">
            {drafts.length > 0 && review.scope && <button type="button" className="btn btn-primary btn-s diff-send"
              disabled={!review.ready} onClick={review.deliver}>
              <Send aria-hidden="true" />{sending ? "送信を予約中…" : `実行役に${drafts.length}件を送る`}
            </button>}
            <button
              type="button"
              className="btn btn-s btn-ghost"
              onClick={() => { review.change({ error: undefined }); refresh(); }}
              disabled={loading || sending}
              aria-label="差分を読み直す"
            >
              <RefreshCw className={loading ? "spin" : undefined} aria-hidden="true" />
              更新
            </button>
            <button type="button" className="icon-btn" onClick={onClose} aria-label="差分を閉じる">
              <X aria-hidden="true" />
            </button>
          </div>
        </header>

        {ready && diff.sharedWorktree && <p className="diff-warning">共有フォルダーのため、他のチケットの変更が含まれる可能性があります。</p>}
        {ready && diff.truncated && <p className="diff-warning">変更が大きいため、ファイル一覧と行数のみ表示しています。</p>}

        {review.issue && <p className="diff-problem" role="alert">
          {review.issue}{review.state.error && drafts.length > 0 && ` ${drafts.length}件を下書きに残しました。`}
        </p>}
        <Detached review={review} awaitingApproval={awaitingApproval} />
        {error ? (
          <div className="diff-state" role="alert">
            <p className="inline-error">変更の取得に失敗しました: {error}</p>
          </div>
        ) : !loaded ? (
          <div className="diff-state">
            <p className="muted" role="status">
              変更を読み込み中
            </p>
          </div>
        ) : !diff ? (
          <div className="diff-state">
            <p className="muted">変更の記録がありません。</p>
          </div>
        ) : stateMessage !== null ? (
          <div className={`diff-state diff-state-${diff.state}`}>
            <FileDiff width={24} height={24} aria-hidden="true" />
            <p>{stateMessage}</p>
          </div>
        ) : files.length === 0 ? (
          <div className="diff-state">
            <FileDiff width={24} height={24} aria-hidden="true" />
            <p>変更されたファイルはありません。</p>
          </div>
        ) : (
          <div className={`diff-body${files.length === 1 ? " is-single" : ""}`}>
            {files.length === 1 && active ? (
              <div className="diff-single">
                <span>{DIFF_STATUS_LABEL[active.status]}</span>
                <strong className="mono">{active.path}</strong>
                {active.oldPath && <span>{active.oldPath} から</span>}
                <span className="num">{fileStatsLabel(active)}</span>
              </div>
            ) : <nav ref={fileList} className="diff-files" aria-label="変更されたファイル">
              {files.map((file) => {
                const isActive = active?.path === file.path;
                const pending = drafts.filter(n => n.anchor.path === file.path && !review.orphan.includes(n)).length;
                const count = pending || submitted.filter(n => n.anchor.path === file.path && !review.previous.includes(n)).length;
                const countLabel = count ? ` ${pending ? "下書き" : "コメント"}${count}件` : "";
                return (
                  <button
                    key={file.path}
                    type="button"
                    className={`diff-file-btn${isActive ? " is-active" : ""}`}
                    title={DIFF_STATUS_LABEL[file.status] + " · " + file.path}
                    aria-current={isActive ? "true" : undefined}
                    aria-label={`${DIFF_STATUS_LABEL[file.status]} ${file.path}${
                      file.oldPath ? `（${file.oldPath} から）` : ""
                    } ${fileStatsLabel(file)}${countLabel}`}
                    onClick={() => {
                      if (isActive && count && !review.moving) {
                        const viewport = main.current!;
                        const notes = [...viewport.querySelectorAll<HTMLElement>(".diff-comment")];
                        const next = notes.find(n => n.getBoundingClientRect().top > viewport.getBoundingClientRect().top + 48);
                        (next ?? notes[0])?.scrollIntoView?.({ block: "center" });
                        return;
                      }
                      if (!review.moving) review.leave();
                      review.change({ selected: file.path });
                    }}
                  >
                    <FileName file={file} />
                    <span className="diff-file-btn-stats num">
                      {count > 0 && <span className={pending ? "diff-count" : "diff-count registered"} title={countLabel}>
                        {pending ? <MessageSquare size={13} /> : <Send size={13} />}{count}
                      </span>}
                      {file.binary ? (
                        "バイナリ"
                      ) : (
                        <>
                          {file.additions > 0 && <span className="diff-add">+{file.additions}</span>}
                          {file.deletions > 0 && <span className="diff-del">−{file.deletions}</span>}
                        </>
                      )}
                    </span>
                  </button>
                );
              })}
            </nav>}
            <div className="diff-main" key={path} ref={main} onScroll={e => {
              if (path && e.currentTarget.clientHeight) positions?.set(path, e.currentTarget.scrollTop);
            }}>
              {active && <FileView file={active} truncated={diff.truncated} review={review} />}
            </div>
          </div>
        )}
      </div>
    </dialog>
  );
}
