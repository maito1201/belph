import type { DecisionChoice } from "../api/types";

// 当時の候補順だけを参照する。数字だけの回答は数量と区別できず、追記には訂正があり得る。
export function numberedChoice(answer: string, choices: readonly DecisionChoice[]): number | undefined {
  const match = /^([1-9１-９])番(?:目)?(?:です|で(?:お願いします)?|に(?:します|してください)|を(?:選びます|お願いします))?[。.!！]?$/.exec(answer.trim());
  if (!match) return;
  const index = Number(match[1].normalize("NFKC")) - 1;
  if (!choices[index]?.label.trim()) return;
  // 独自に番号を振った候補では表示順と食い違う可能性がある。
  if (choices.some(({ label }) => /^[①-④]/.test(label.trim()) ||
      /^(?:第?\d+番|\(?\d+(?:$|[).、:]))/.test(label.trim().normalize("NFKC")))) return;
  return index;
}
