import { ChevronRight } from "lucide-react";
import type { ChatMessage as Message } from "../api/types";
import { formatTime } from "./board";

/** バックエンドが付ける先頭の絵文字を外す */
const LEADING_EMOJI = /^\p{Extended_Pictographic}\uFE0F?\s*/u;

/** チャットの発言1つ。右の列と、初期設定の下の帯で同じ見た目にする */
export default function ChatMessage({ message: m }: { message: Message }) {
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
