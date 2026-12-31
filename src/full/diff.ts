// 変更したコード（差分）の表示で共有する文言

import type { DiffFile, DiffLine, DiffState, DiffStatus } from "../api/types";

export function reference(file: DiffFile, line: DiffLine) {
  if (line.kind === "add" && line.newLine != null) return `${file.path} の追加行（変更後 ${line.newLine}行目）`;
  if (line.kind === "del" && line.oldLine != null) return `${file.oldPath ?? file.path} の削除行（変更前 ${line.oldLine}行目）`;
  return null;
}

export const DIFF_STATUS_LABEL: Record<DiffStatus, string> = {
  added: "追加",
  modified: "変更",
  deleted: "削除",
  renamed: "名前変更",
  copied: "コピー",
  type_changed: "種類変更",
  unknown: "変更",
};

/** 状態だけで足りる時の説明（バックエンドの message が無い時） */
export function diffEmptyMessage(state: DiffState): string {
  switch (state) {
    case "empty":
      return "変更されたファイルはありません。";
    case "not_git":
      return "作業ディレクトリは Git のリポジトリではありません。";
    case "missing_dir":
      return "作業ディレクトリが見つかりません。";
    case "unavailable":
      return "この仕事の変更の記録がありません。";
    case "error":
      return "差分を取得できませんでした。";
    case "ready":
      return "";
  }
}

/** ファイル1つの行数の表示（「+3 −1」、バイナリは「バイナリ」） */
export function fileStatsLabel(file: DiffFile): string {
  if (file.binary) return "バイナリ";
  const parts: string[] = [];
  if (file.additions > 0) parts.push(`+${file.additions}`);
  if (file.deletions > 0) parts.push(`−${file.deletions}`);
  return parts.join(" ");
}
