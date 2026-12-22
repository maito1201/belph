// Belph のロゴマーク（ナマケモノの顔を線画にしたもの）。状態は右下のドットの色で示す。
// props の形は full・mini の両方から使うので変えないこと。

import "./Sloth.css";

export type SlothMood = "sleeping" | "working" | "alert" | "happy";

export interface SlothProps {
  mood: SlothMood;
  /** px。省略時 64 */
  size?: number;
  className?: string;
}

export const SLOTH_LABELS: Record<SlothMood, string> = {
  sleeping: "Belph: 待機中",
  working: "Belph: 実行中",
  alert: "Belph: 要対応あり",
  happy: "Belph: 本日完了あり",
};

export default function Sloth({ mood, size = 64, className }: SlothProps) {
  const classes = ["sloth", `sloth--${mood}`, className].filter(Boolean).join(" ");
  return (
    <svg className={classes} viewBox="0 0 24 24" width={size} height={size} role="img" aria-label={SLOTH_LABELS[mood]}>
      <circle className="sloth__face" cx="11" cy="11" r="8.25" fill="none" stroke="currentColor" strokeWidth="1.5" />
      {/* 外側に垂れた目の模様 */}
      <path d="M9.3 9.9 6.2 12.1M12.7 9.9l3.1 2.2" stroke="currentColor" strokeWidth="2.3" strokeLinecap="round" />
      <circle cx="11" cy="13.6" r="0.95" fill="currentColor" />
      <circle className="sloth__status" cx="19" cy="19" r="3.1" />
    </svg>
  );
}
