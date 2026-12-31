import { useEffect, useId, useLayoutEffect, useRef, type KeyboardEvent, type RefObject } from "react";
import type { ChatMessage } from "../api/types";
import { ArrowUp, LoaderCircle, X } from "lucide-react";
import BelphMark from "../components/BelphMark";
import Message from "./ChatMessage";
import "./chat.css";

/** 入力欄の高さの上限（6行ぶん + 余白） */
const MAX_INPUT_HEIGHT = 6 * 21 + 8;

export interface ChatPanelProps {
  composerOnly?: boolean;
  messages: ChatMessage[];
  /** アシスタントが書いている途中の文章 */
  streaming: string;
  busy: boolean;
  draft: string;
  sending?: boolean;
  consultation?: { id: number; title?: string; close(): void };
  onDraftChange(text: string): void;
  /** 入力欄の文章を送る（空なら何もしない） */
  onSubmit(): void;
  inputRef: RefObject<HTMLTextAreaElement | null>;
  error: string | null;
}

/** IME 変換を確定する Enter では送らない */
export function isSendKey(e: KeyboardEvent<HTMLTextAreaElement>): boolean {
  if (e.key !== "Enter" || e.shiftKey) return false;
  return !(e.nativeEvent.isComposing || e.keyCode === 229);
}

export default function ChatPanel(props: ChatPanelProps) {
  const { messages, streaming, busy, draft, sending, consultation, onDraftChange, onSubmit, inputRef, error } = props;
  const logRef = useRef<HTMLDivElement>(null);
  const destination = useId();
  const writing = !props.composerOnly && !!consultation;

  // 新着・書きかけが増えたら一番下へ（200件で頭打ちになっても気づけるよう、件数ではなく最後の id を見る）
  const lastId = messages.length > 0 ? messages[messages.length - 1].id : null;
  useEffect(() => {
    const el = logRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [lastId, streaming, busy, props.composerOnly, writing]);

  // 入力に合わせて高さを変える（最大6行）
  useLayoutEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, MAX_INPUT_HEIGHT)}px`;
  }, [draft, inputRef, consultation?.id, props.composerOnly]);

  const target = consultation && (
    <div className="composer-target">
      <span id={destination}>
        <span className="num">#{consultation.id}</span> {consultation.title || "チケットの相談"}
      </span>
      <button type="button" className="icon-btn" aria-label="一般の相談に戻る" title="一般の相談に戻る" onClick={consultation.close}>
        <X size={14} aria-hidden="true" />
      </button>
    </div>
  );

  return (
    <section className={props.composerOnly ? "chat chat-entry" : writing ? "chat chat-consult" : "chat"} aria-label="アシスタントとのチャット">
      {writing && (
        <header className="consult-head">
          <h2>アシスタントに相談</h2>
          {target}
        </header>
      )}
      {!props.composerOnly && !writing && <>
      <header className="chat-head">
        <h2>アシスタント</h2>
        {busy ? (
          <span className="chat-state" role="status">
            <LoaderCircle className="spin" width={12} height={12} aria-hidden="true" />
            応答中
          </span>
        ) : (
          <span className="chat-state">
            <span className="dot" aria-hidden="true" />
            待機中
          </span>
        )}
      </header>

      <div className="chat-log" ref={logRef} aria-live="polite">
        {messages.length === 0 && !streaming && (
          <div className="chat-empty">
            <BelphMark mood="sleeping" size={20} />
            <p>進めたい仕事を下の入力欄に書いてください。</p>
          </div>
        )}
        {messages.map((m) => (
          <Message key={m.id} message={m} />
        ))}
        {streaming ? (
          <Message message={{ id: -1, role: "assistant", text: streaming, at: "" }} />
        ) : (
          busy && (
            <div className="msg msg-assistant msg-typing" aria-label="アシスタントが入力中">
              <span />
              <span />
              <span />
            </div>
          )
        )}
      </div>

      </>}
      <div className="chat-compose">
        {error && (
          <p className="inline-error" role="alert">
            送信に失敗しました: {error}
          </p>
        )}
        <form
          className="composer"
          onSubmit={(e) => {
            e.preventDefault();
            onSubmit();
          }}
        >
          <textarea
            key={consultation?.id ?? "general"}
            ref={inputRef}
            rows={1}
            readOnly={sending}
            value={draft}
            onChange={(e) => onDraftChange(e.target.value)}
            onKeyDown={(e) => {
              if (!isSendKey(e)) return;
              e.preventDefault();
              onSubmit();
            }}
            placeholder={sending ? "送信中" : consultation ? "相談内容を入力" : "アシスタントに依頼"}
            aria-label="アシスタントへのメッセージ"
            aria-describedby={consultation && destination}
          />
          <div className="composer-foot">
            {props.composerOnly && consultation ? target : (
              <span className="composer-hint">
                <kbd>Enter</kbd> 送信 · <kbd>Shift</kbd>+<kbd>Enter</kbd> 改行
              </span>
            )}
            <button type="submit" className="send-btn" disabled={sending || !draft.trim()} aria-label="送信">
              <ArrowUp width={14} height={14} aria-hidden="true" />
            </button>
          </div>
        </form>
      </div>
    </section>
  );
}
