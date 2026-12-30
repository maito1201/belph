// 変更したコードのレビュー。アプリの中で、ファイルごとの差分を読む
import { FileDiff, MessageSquarePlus, RefreshCw, X } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import type { DiffFile, DiffHunk, DiffLine, Task } from "../api/types";
import { DIFF_STATUS_GLYPH, DIFF_STATUS_LABEL, diffEmptyMessage, fileStatsLabel, reference, type ReviewLine } from "./diff";
import { useReplyDraft } from "./ReplyDrafts";
import type { TaskDiffView } from "./useTaskDiff";
import "./diff.css";

export interface DiffReviewProps {
  task: Task;
  awaitingApproval: boolean;
  changes: TaskDiffView;
  canAsk: boolean;
  onClose(): void;
  focusReply(): void;
}

type Ask = (line: ReviewLine) => void;

const lineSign = (kind: string) => (kind === "add" ? "+" : kind === "del" ? "−" : kind === "meta" ? "\\" : " ");

function HunkView({ hunk, file, ask, first }: { hunk: DiffHunk; file: DiffFile; ask?: Ask; first?: DiffLine }) {
  return (
    <div className="diff-hunk" role="group" aria-label={hunk.header}>
      <div className="diff-hunk-head mono">{hunk.header}</div>
      <div className="diff-lines">
        {hunk.lines.map((line, i) => {
          const ref = ask && reference(file, line);
          return <div key={i} className={`diff-line diff-line-${line.kind}`}>
            {ref && ask && (
              <button type="button" className="diff-ask" tabIndex={first === line ? 0 : -1}
                aria-label={`${ref}について実行役に質問`} title="この行について実行役に質問"
                onClick={() => ask({ label: ref, path: file.path, text: line.text })}>
                <MessageSquarePlus size={14} aria-hidden="true" />
              </button>
            )}
            <span className="diff-no num" aria-hidden="true">{line.oldLine}</span>
            <span className="diff-no num" aria-hidden="true">{line.newLine}</span>
            <span className="diff-sign" aria-hidden="true">
              {lineSign(line.kind)}
            </span>
            <span className="diff-code mono">{line.text}</span>
          </div>;
        })}
      </div>
    </div>
  );
}

function FileView({ file, truncated, ask }: { file: DiffFile; truncated: boolean; ask?: Ask }) {
  // 変更が何千行あっても Tab は1回。変更行の間は上下キーで移動する。
  const first = ask && file.hunks.flatMap(h => h.lines).find(line => reference(file, line));
  return (
    <section className="diff-file-view" aria-label={`${file.path} の差分`} onKeyDown={event => {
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
          file.hunks.map((hunk, i) => <HunkView key={`${hunk.header}-${i}`} hunk={hunk} file={file} ask={ask} first={first} />)
        )}
      </div>
    </section>
  );
}

export default function DiffReview({ task, changes, awaitingApproval, canAsk, onClose, focusReply }: DiffReviewProps) {
  const { diff, error, loaded, loading, refresh } = changes;
  const { draft, setLine, stale } = useReplyDraft(task);
  const modal = useRef<HTMLDialogElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const [selected, setSelected] = useState<string | null>(null);

  useLayoutEffect(() => {
    const dialog = modal.current!;
    if (dialog.showModal) dialog.showModal();
    else dialog.open = true;
    heading.current?.focus();
    return () => dialog.close?.();
  }, []);

  const ask = canAsk && !loading && !stale && !draft.sending && diff?.live && !diff.sharedWorktree
    ? (line: ReviewLine) => {
        setLine(line);
        onClose();
        requestAnimationFrame(focusReply);
      }
    : undefined;

  const title = diff?.sharedWorktree ? "共有フォルダーの変更" : "変更したコード";
  const ready = diff?.state === "ready";
  const files = ready ? diff.files : [];
  const active = files.find((f) => f.path === selected) ?? files.find(f => f.additions || f.deletions) ?? files[0];
  const stateMessage = diff && !ready ? (diff.message ?? diffEmptyMessage(diff.state)) : null;

  return (
    <dialog className="diff-scrim" ref={modal} aria-label={`#${task.id} ${task.title} の${title}`}
      onClick={e => { if (e.target === e.currentTarget) onClose(); }}
      onKeyDown={e => {
        if (e.key !== "Escape" || e.nativeEvent.isComposing || e.keyCode === 229) return;
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }}
      onCancel={e => { e.preventDefault(); onClose(); }}>
      <div className="diff-review">
        <header className="diff-head">
          <div className="diff-head-title">
            <FileDiff width={16} height={16} aria-hidden="true" />
            <h2 tabIndex={-1} ref={heading} title={diff?.repoRoot ?? undefined}>
              #{task.id} {task.title}
            </h2>
            {ready && files.length > 1 && <span className="num">{files.length} ファイル · +{diff.additions} −{diff.deletions}</span>}
            {ready && diff.live && !diff.sharedWorktree &&
              <span className="diff-live">{awaitingApproval ? "承認待ちの変更" : "実行中の変更"}</span>}
          </div>
          <div className="diff-head-actions">
            <button
              type="button"
              className="btn btn-s btn-ghost"
              onClick={refresh}
              disabled={loading}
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
            ) : <nav className="diff-files" aria-label="変更されたファイル">
              {files.map((file) => {
                const isActive = active?.path === file.path;
                return (
                  <button
                    key={file.path}
                    type="button"
                    className={`diff-file-btn${isActive ? " is-active" : ""}`}
                    aria-current={isActive ? "true" : undefined}
                    aria-label={`${DIFF_STATUS_LABEL[file.status]} ${file.path}${
                      file.oldPath ? `（${file.oldPath} から）` : ""
                    } ${fileStatsLabel(file)}`}
                    onClick={() => setSelected(file.path)}
                  >
                    <span className={`diff-status diff-status-${file.status}`} aria-hidden="true">
                      {DIFF_STATUS_GLYPH[file.status]}
                    </span>
                    <span className="diff-file-btn-path">
                      <span className="mono">{file.path}</span>
                      {file.oldPath && <span className="diff-file-old mono">{file.oldPath} から</span>}
                    </span>
                    <span className="diff-file-btn-stats num">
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
            <div className="diff-main" key={active?.path}>
              {active && <FileView file={active} truncated={diff.truncated} ask={ask} />}
            </div>
          </div>
        )}
      </div>
    </dialog>
  );
}
