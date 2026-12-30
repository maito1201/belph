import { Fragment, useEffect, useLayoutEffect, useRef } from "react";
import { ArrowUp, ChevronRight, LoaderCircle } from "lucide-react";
import { StatusIcon } from "../../components/icons";
import ChatMessage from "../ChatMessage";
import { isSendKey } from "../ChatPanel";
import type { Onboarding } from "./useOnboarding";
import { reducedMotion } from "./viewTransition";
import "../chat.css";
import "../automation.css";
import "./ob-chat.css";

export interface ObChatProps {
  chaptersInStage?: boolean;
  /** 対話の進行（useOnboarding の戻り値） */
  ob: Onboarding;
}

/** 前の拍の発言を、今の拍のやり取りの上に覗かせる高さ（px） */
const PEEK = 30;

/** 入力欄の高さの上限（6行ぶん + 余白） */
const MAX_INPUT_HEIGHT = 6 * 21 + 8;

/** 発言が足された時に、前の発言が上へ流れる時間（ms） */
const FLOW = 280;

/** 初期設定とパーソナライズ設定の、下の帯。上から、章の行と誰の番か・発言・操作 */
export default function ObChat({ ob, chaptersInStage }: ObChatProps) {
  const { advance, back, turn, placeholder, draft } = ob;
  const logRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const rowRef = useRef<HTMLDivElement>(null);
  const primaryRef = useRef<HTMLButtonElement>(null);
  /** 操作の行のボタンにフォーカスがあった */
  const onRow = useRef(false);
  const tops = useRef(new Map<string, number>());

  // 最新の発言を下端に出す。発言が足されたら、前の発言は跳ばずに上へ流れる
  useLayoutEffect(() => {
    const log = logRef.current;
    if (!log) return;
    // 今の拍のやり取り（問い・答え・返事）が全部入る高さにする。前の拍の発言は、その上に少しだけ覗かせる
    const first = log.querySelector<HTMLElement>("[data-here]");
    const peek = first?.previousElementSibling ? PEEK : 0;
    log.classList.toggle("has-earlier", peek > 0);
    // 前に決めた高さが残っていると、中身より高い時に測り違える
    log.style.height = "";
    if (first) log.style.height = `${log.scrollHeight - first.offsetTop + peek}px`;
    log.scrollTop = log.scrollHeight;
    const before = tops.current;
    const now = new Map<string, number>();
    const still = reducedMotion();
    for (const el of Array.from(log.children) as HTMLElement[]) {
      const key = el.dataset.key;
      if (!key) continue;
      const top = el.getBoundingClientRect().top;
      now.set(key, top);
      const moved = (before.get(key) ?? top) - top;
      if (still || Math.abs(moved) <= 0.5 || typeof el.animate !== "function") continue;
      const easing = getComputedStyle(el).getPropertyValue("--ease").trim() || "ease";
      el.animate([{ transform: `translateY(${moved}px)` }, { transform: "none" }], { duration: FLOW, easing });
    }
    tops.current = now;
  });

  // 書いた文が全部見えるよう、入力に合わせて高さを変える（最大6行）
  useLayoutEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, MAX_INPUT_HEIGHT)}px`;
  }, [draft, placeholder]);

  // 入力欄が出たら、すぐ書けるようにする
  const composing = placeholder !== null;
  useEffect(() => {
    if (composing) inputRef.current?.focus({ preventScroll: true });
  }, [composing, ob.beat.id, turn]);

  // 操作の行は拍と番ごとに作り直すので、押したボタンは消える。キーボードで押して進める人が続けて押せるように、
  // フォーカスが行き場を失っていたら、次に出た主ボタンへ移す
  useLayoutEffect(() => {
    const active = document.activeElement;
    if (active && active !== document.body) {
      if (!rowRef.current?.contains(active)) onRow.current = false;
    } else if (onRow.current) primaryRef.current?.focus({ preventScroll: true });
  });

  // 入力欄の外では、→ と Enter で進み、← で戻る。書いている最中の欄と、ボタンの上の Enter は、その部品に任せる
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || e.isComposing) return;
      const t = e.target as HTMLElement;
      if (t.isContentEditable || t.tagName === "SELECT" || t.tagName === "INPUT" || t.tagName === "TEXTAREA") return;
      if (e.key === "ArrowRight" || (e.key === "Enter" && t.tagName !== "BUTTON")) {
        e.preventDefault();
        advance();
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        back();
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [advance, back]);

  const classes = ["chat", "ob-chat", ob.intro ? "is-intro" : "", ob.leaving ? "is-leaving" : ""].filter(Boolean).join(" ");
  // 操作の行は、拍と番が変わるたびに現れ直す
  const rowKey = `${ob.beat.id}:${turn}`;

  return (
    <section className={classes} aria-label="アシスタントとのチャット" data-turn={turn}>
      <div className="ob-rail">
        <div className="ob-col ob-rail-in">
          {chaptersInStage ? <h2 className="ob-edit-title">仕事の進め方</h2> : <nav className="wf-crumbs ob-chapters" aria-label="章">
            {ob.chapters.map((c, i) => {
              const later = c.later ? " is-later" : "";
              return (
                <Fragment key={c.name}>
                  {i > 0 && <ChevronRight width={14} height={14} aria-hidden="true" />}
                  {c.here ? (
                    <span className="wf-crumb is-here" aria-current="step">
                      {c.name}
                    </span>
                  ) : c.canJump ? (
                    <button type="button" className={`wf-crumb${later}`} onClick={() => ob.jump(i)}>
                      {c.name}
                    </button>
                  ) : (
                    <span className={`wf-crumb${later}`}>{c.name}</span>
                  )}
                </Fragment>
              );
            })}
          </nav>}
          {turn === "talk" ? (
            <span className="chat-state" role="status">
              <LoaderCircle className="spin" width={12} height={12} aria-hidden="true" />
              応答中
            </span>
          ) : turn === "ask" ? (
            <span className="chat-state is-ask">
              <StatusIcon status="needs_you" size={12} />
              あなたの番
            </span>
          ) : (
            <span className="chat-state">
              <span className="dot" aria-hidden="true" />
              待機中
            </span>
          )}
        </div>
      </div>

      <div className="chat-log" ref={logRef} aria-live="polite">
        {ob.log.map((l) => (
          <div key={l.key} data-key={l.key} data-here={l.here || undefined} className={l.old ? "ob-line is-old" : "ob-line"}>
            <ChatMessage message={{ id: 0, role: l.role, text: l.text, at: "" }} />
          </div>
        ))}
        {ob.typing && (
          <div className="msg msg-assistant msg-typing" data-key="typing" data-here aria-label="アシスタントが入力中">
            <span />
            <span />
            <span />
          </div>
        )}
      </div>

      <div className="ob-actions">
        <div className="ob-col ob-actions-in">
          <div
            className="ob-row"
            ref={rowRef}
            onFocus={() => {
              onRow.current = true;
            }}
            // 消えたボタンは、移り先なしでフォーカスを失う。ほかへ移した時だけ、行から離れたとする
            onBlur={(e) => {
              if (e.relatedTarget) onRow.current = false;
            }}
          >
            {ob.primary !== null && (
              <Fragment key={rowKey}>
                <button ref={primaryRef} type="button" className="btn btn-primary" onClick={advance}>
                  {ob.primary}
                  <kbd>Enter</kbd>
                </button>
                {!ob.intro && (
                  <button type="button" className="btn btn-ghost" onClick={ob.openQuestion} disabled={!ob.canQuestion}>
                    質問・修正を頼む
                  </button>
                )}
                {ob.hand && ob.mode === "setup" && (
                  <button type="button" className="btn btn-ghost" onClick={ob.closeHand}>
                    説明に戻る
                  </button>
                )}
                {!ob.intro && ob.canBack && (
                  <button type="button" className="btn btn-ghost" onClick={back}>
                    戻る
                  </button>
                )}
              </Fragment>
            )}
            {ob.candidates.map((c) => (
              <button key={`${rowKey}:${c.label}`} type="button" className="btn btn-s" title={c.label} onClick={() => ob.pick(c)}>
                {c.label}
              </button>
            ))}
          </div>
          {ob.error && (
            <p className="inline-error" role="alert">
              {ob.error}
            </p>
          )}
          {placeholder !== null && (
            <form
              className="composer"
              onSubmit={(e) => {
                e.preventDefault();
                ob.submit();
              }}
            >
              <textarea
                ref={inputRef}
                rows={1}
                value={draft}
                onChange={(e) => ob.setDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.metaKey || e.ctrlKey || e.altKey || e.nativeEvent.isComposing) return;
                  if (isSendKey(e)) {
                    e.preventDefault();
                    ob.submit();
                  } else if (!draft && e.key === "ArrowRight") {
                    e.preventDefault();
                    advance();
                  } else if (!draft && e.key === "ArrowLeft") {
                    e.preventDefault();
                    back();
                  }
                }}
                placeholder={placeholder}
                aria-label="アシスタントへのメッセージ"
              />
              <div className="composer-foot">
                <span className="ob-foot-l">
                  <span className="composer-hint">
                    <kbd>Enter</kbd> 送信
                  </span>
                  {turn === "ask" && ob.canBack && (
                    <button type="button" className="btn btn-ghost btn-s" onClick={back}>
                      戻る
                    </button>
                  )}
                </span>
                <button type="submit" className="send-btn" disabled={!draft.trim()} aria-label="送信">
                  <ArrowUp width={14} height={14} aria-hidden="true" />
                </button>
              </div>
            </form>
          )}
        </div>
      </div>
    </section>
  );
}
