import { useEffect, useLayoutEffect, useRef, type KeyboardEvent, type RefObject } from "react";
import type { ChatMessage } from "../api/types";
import { ArrowUp, ChevronRight, LoaderCircle } from "lucide-react";
import BelphMark from "../components/BelphMark";
import { formatTime } from "./board";
import "./chat.css";

/** 入力欄の高さの上限（6行ぶん + 余白） */
const MAX_INPUT_HEIGHT = 6 * 21 + 8;

export interface ChatPanelProps {
  messages: ChatMessage[];
  /** アシスタントが書いている途中の文章 */
  streaming: string;
  busy: boolean;
  onboarding: boolean;
  draft: string;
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
  const { messages, streaming, busy, onboarding, draft, onDraftChange, onSubmit, inputRef, error } = props;
  const logRef = useRef<HTMLDivElement>(null);

  // 新着・書きかけが増えたら一番下へ（200件で頭打ちになっても気づけるよう、件数ではなく最後の id を見る）
  const lastId = messages.length > 0 ? messages[messages.length - 1].id : null;
  useEffect(() => {
    const el = logRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [lastId, streaming, busy]);

  // 入力に合わせて高さを変える（最大6行）
  useLayoutEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, MAX_INPUT_HEIGHT)}px`;
  }, [draft, inputRef]);


  return (
    <section className={onboarding ? "chat chat-onboarding" : "chat"} aria-label="アシスタントとのチャット">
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
            <p>
              {onboarding
                ? "最初に普段の業務を聞き取り、タスクの取得元を設定します。"
                : "タスクの追加・着手・状況確認を依頼できます。"}
            </p>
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
            ref={inputRef}
            rows={1}
            value={draft}
            onChange={(e) => onDraftChange(e.target.value)}
            onKeyDown={(e) => {
              if (!isSendKey(e)) return;
              e.preventDefault();
              onSubmit();
            }}
            placeholder={onboarding ? "普段の業務を入力" : "アシスタントに依頼"}
            aria-label="アシスタントへのメッセージ"
          />
          <div className="composer-foot">
            <span className="composer-hint">
              <kbd>Enter</kbd> 送信 · <kbd>Shift</kbd>+<kbd>Enter</kbd> 改行
            </span>
            <button type="submit" className="send-btn" disabled={!draft.trim()} aria-label="送信">
              <ArrowUp width={14} height={14} aria-hidden="true" />
            </button>
          </div>
        </form>
      </div>
    </section>
  );
}

/** バックエンドが付ける先頭の絵文字を外す */
const LEADING_EMOJI = /^\p{Extended_Pictographic}\uFE0F?\s*/u;

function Message({ message: m }: { message: ChatMessage }) {
  if (m.role === "activity") {
    return (
      <p className="msg-activity">
        <ChevronRight width={12} height={12} aria-hidden="true" />
        <span>{m.text.replace(LEADING_EMOJI, "")}</span>
      </p>
    );
  }
  const time = m.at ? formatTime(m.at) : undefined;
  if (m.role === "user") {
    return (
      <div className="msg msg-user">
        <div className="msg-user-box" title={time}>
          {m.text}
        </div>
      </div>
    );
  }
  return (
    <div className="msg msg-assistant" title={time}>
      {m.text}
    </div>
  );
}
