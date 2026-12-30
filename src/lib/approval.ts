// 承認の判断材料。カードの要約（summary）は1行目や先頭だけのことがあるので、実際に実行される内容の全文を出す。

import type { Approval } from "../api/types";

/** OpenCode の依頼に Belph が付けた起動時の作業フォルダー。 */
export function approvalWorkspace(a: Approval): string | undefined {
  const input = a.input;
  if (!input || typeof input !== "object" || !("toolCallId" in input) || !("belphWorkspace" in input)) return;
  const workspace = input.belphWorkspace;
  if (workspace && typeof workspace === "object" && "cwd" in workspace && typeof workspace.cwd === "string") {
    return workspace.cwd;
  }
}

/** 承認すると実行される内容の全文。Bash はコマンドそのもの、それ以外は入力の JSON */
export function approvalDetail(a: Approval): string {
  const input = a.input;
  if (a.toolName === "Bash" && input && typeof input === "object" && "command" in input) {
    const command = (input as { command: unknown }).command;
    if (typeof command === "string") return command;
  }
  const json = JSON.stringify(input, null, 2) ?? "";
  const cwd = approvalWorkspace(a);
  return cwd ? `作業フォルダー  ${cwd}\n記載パスの文字列を比較。リンク先やコマンドの影響範囲は未確認です。\n\n${json}` : json;
}

/** 新しい承認カードが出てから許可・却下を受け付けるまでの時間。押そうとした瞬間に差し替わったカードを誤って許可しないため */
export const APPROVAL_ARM_MS = 700;
