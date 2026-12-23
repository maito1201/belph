// 初期設定とパーソナライズ設定の対話の画面で、台本・状態・場面が共有する型。

import type { BelphClient } from "../../api/client";
import type { AutoPrompts, Catalog, OnboardingStep, PhaseRule, Settings, Snapshot, Workflow } from "../../api/types";

/** setup: 初回の初期設定 / edit: 設定から入る変更 */
export type ObMode = "setup" | "edit";
/** ステージに出す場面 */
export type ObScene = "hello" | "four" | "profile" | "policy" | "wf" | "stages" | "board";
/** talk: Belph が話している・応答を待っている / read: 読んで次へ進む / ask: 利用者の回答を待っている */
export type ObTurn = "talk" | "read" | "ask";

/** 対話で決める物の全体。前後を比べて、変わった所を求める */
export interface Personalization {
  settings: Settings;
  workflow: Workflow;
}

/** 設定の前後で変わった所の1つ */
export type Change =
  /** section: 「## 」見出しの文字列 */
  | { kind: "profile"; section: string }
  /** added: 足された・変わった行（変更後の文） / removed: 消えた行（変更前の文） */
  | { kind: "policy"; line: string; op: "added" | "removed" }
  /** added: 足されたノード / changed: enabled か設定値が変わったノード / removed: 消されたノード */
  | { kind: "node"; id: string; op: "added" | "changed" | "removed" }
  /** 足された線と、外された線 */
  | { kind: "edge"; from: string; to: string; op: "added" | "removed" }
  | { kind: "stage"; phase: string; field: "label" | "workflow" | "cautions" | "added" | "removed" }
  | { kind: "item"; phase: string; id: string; op: "added" | "changed" | "removed" };

/** 回答候補 */
export interface Candidate {
  label: string;
  /** アシスタントを呼ばずに進める */
  local?: boolean;
}

/** 台本の1拍 */
export interface Beat {
  id: string;
  chapter: 0 | 1 | 2 | 3 | 4;
  scene: ObScene;
  /** 章の頭 */
  first?: boolean;
  /** 固定の Belph の文 */
  pre: string[];
  /** 業務の説明があって仕事を集める時だけ、最後の文に続ける文 */
  whenCollecting?: string;
  /** 場面に、終わるまで先へ進めない動きがある。lateFrom: pre のうち、この添字からの文は、動きが終わってから言う */
  motion?: { lateFrom?: number };
  /** fromPrefetch: 問いの文を、裏で先に送ったこの step の応答から取る */
  ask?: { step: OnboardingStep; candidates: Candidate[]; placeholder: string; fromPrefetch?: OnboardingStep };
  /** この拍に入った時に裏で送る */
  prefetch?: OnboardingStep;
  /** 図のスイッチを直接切れるノード */
  directNode?: string;
}

export interface ObFourProps {
  now: Personalization;
  catalog: Catalog;
  mode: ObMode;
  changed: Change[];
  /** 項目を押した時（番号は 0〜3）。渡すと、項目が押せるようになる */
  onOpen?(index: number): void;
}

export interface ObDocProps {
  kind: "profile" | "policy";
  text: string;
  defaults: AutoPrompts;
  changed: Change[];
  /** 聞いている節（「## 」見出しの文字列） */
  askSection?: string;
  animate: boolean;
  /** 聞いている場所に直接書いた行を回答として送る */
  onAnswer(text: string): void;
}

export interface ObFlowProps {
  snapshot: Snapshot;
  /** 開いている階層（ファンクションの id） */
  level: string;
  selected: string | null;
  changed: Change[];
  /** 仕事1件が流れる例の再生 */
  play: "none" | "tick" | "ticket" | "organize" | "execute" | "loop" | "end";
  directNode?: string;
  /** 例を動かさずに、動かし終えた姿を出す */
  rest: boolean;
  /** 例の主役を絞らずに、全部を通常の明るさで出す */
  bright?: boolean;
  onToggle(id: string, enabled: boolean): void;
  /** 例の動きが終わった */
  onRest(): void;
}

export interface ObStagesProps {
  rules: PhaseRule[];
  /** 開いている段階の id */
  tab: string;
  changed: Change[];
  askField?: "cautions" | "acceptance";
  /** 明るく出す物（data-k の名前。tabs はタブの全部）。null なら全部 */
  hero: string[] | null;
  /** 上に出す、仕事1件の行。in: 出す / out: 消えていく */
  row?: "in" | "out";
  onTab(phase: string): void;
  onAnswer(text: string): void;
}

export interface OnboardingProps {
  snapshot: Snapshot;
  client: BelphClient;
  mode: ObMode;
  /** アシスタントが書いている途中の文章 */
  streaming: string;
  /** 最後の拍（ふだんの画面を見せる拍）に着いた・離れた */
  onPreview(preview: boolean): void;
  onFinish(): void;
}
