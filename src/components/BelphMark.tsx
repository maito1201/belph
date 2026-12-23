// Belph のロゴマーク。状態は右下のドットの色で示す。
// props の形は full・mini の両方から使うので変えないこと。

import { useId } from "react";
import belphMark from "../assets/belph-mark.png";
import "./BelphMark.css";

export type MarkMood = "sleeping" | "working" | "alert" | "happy";

export interface BelphMarkProps {
  mood: MarkMood;
  /** px。省略時 64 */
  size?: number;
  className?: string;
}

export const MARK_LABELS: Record<MarkMood, string> = {
  sleeping: "Belph: 待機中",
  working: "Belph: 実行中",
  alert: "Belph: 要対応あり",
  happy: "Belph: 本日完了あり",
};

export default function BelphMark({ mood, size = 64, className }: BelphMarkProps) {
  const maskId = useId();
  const classes = ["belph-mark", `belph-mark--${mood}`, className].filter(Boolean).join(" ");
  return (
    <svg className={classes} viewBox="0 0 24 24" width={size} height={size} role="img" aria-label={MARK_LABELS[mood]}>
      {/* 画像は白一色なので、形だけを借りて文字色で塗る */}
      <mask id={maskId}>
        <image href={belphMark} x="0" y="0" width="20" height="20" />
      </mask>
      <rect className="belph-mark__logo" x="0" y="0" width="20" height="20" fill="currentColor" mask={`url(#${maskId})`} />
      <circle className="belph-mark__status" cx="19" cy="19" r="3.1" />
    </svg>
  );
}
