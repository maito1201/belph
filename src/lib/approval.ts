// 承認の判断材料。カードの要約（summary）は1行目や先頭だけのことがあるので、実際に実行される内容の全文を出す。

import type { Approval, Task } from "../api/types";
import { gitApproval, repeatsCommand } from "./gitApproval";

/** 新しい承認カードが出てから許可・却下を受け付けるまでの時間。押そうとした瞬間に差し替わったカードを誤って許可しないため */
export const APPROVAL_ARM_MS = 700;

// summary は通知履歴用に省略される。承認の操作対象には常に元の入力か Belph が照合した値を使う。
export interface ApprovalPresentation {
  title: string;
  target: string;
  structured: boolean;
  isFile: boolean;
  showOriginal: boolean;
  acceptsReason: boolean;
  command?: string;
  git?: ReturnType<typeof gitApproval>;
  /** 追加権限の対象が全て特定できた場合の原文。パスは省略・正規化しない。 */
  access?: string;
  reason?: string;
  cwd?: string;
  relation?: string;
  prior?: { allowed: number; denied: number };
  previous?: {
    summary: string;
    feedback?: string;
    plannedReason?: string;
  };
  details?: string;
  repeatFile?: string;
  scopeNote?: string;
  editTarget?: string;
  compareReadId?: string;
  plannedReason?: string;
  scope?: string;
  paths?: string[];
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

const invisible = /[\u00ad\u061c\u200b-\u200f\u2028-\u202e\u2060\u2066-\u2069\ufeff]/u;

function content(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() && !invisible.test(value) ? value : undefined;
}

// 不可視文字や双方向制御文字でパスや拡張子を誤認しないよう、文字コードで位置を示す。
function visibleText(value: string) {
  return value.replace(new RegExp(invisible, "gu"), c => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"));
}

const labels = new Map([
  ["command", "コマンド実行"], ["read", "読み取り"], ["file", "ファイル操作（種類未確認）"],
  ["path", "パス指定（種類未確認）"],
  ["edit", "ファイル変更"], ["delete", "削除"], ["network", "ネットワーク接続"], ["permissions", "権限の追加"],
]);

// 外部パスへのアクセス申請は kind=other。照合済みの先行通知がある場合だけ目的を示す。
const fileIntents = new Map([
  ["read", "読み取り"], ["edit", "編集のためのアクセス"], ["write", "書き込みのためのアクセス"],
  ["glob", "ファイル名の検索"], ["grep", "ファイル内容の検索"],
]);

// 実行・作業場所・パスの照合は承認待ちの間だけ Rust が行う。
// 旧履歴の回数や、ツールが送った rawInput から前回の意味を復元しない。
function accessKind({ action, intent }: Record<string, unknown>) {
  if (action === "read" && (intent == null || intent === "read")) return "read";
  if (action === "file" && (intent === "read" || intent === "edit" || intent === "write")) return intent;
}

function previousDecision(meta: Record<string, unknown>) {
  const last = record(meta.previous);
  const kind = accessKind(last);
  if (!kind || !accessKind(meta) || (last.decision !== "allow" && last.decision !== "deny")) return;
  const denied = last.decision === "deny";
  return {
    summary: `前回は${fileIntents.get(kind)}を${denied ? "却下" : "許可"}`,
    feedback: denied ? content(last.feedback) : undefined,
    plannedReason: kind !== "read" ? content(last.plannedReason) : undefined,
  };
}

// 追加の許可範囲を一部でも読み落とさないよう、全項目を確定できた依頼だけを展開する。
function fileAccess(value: unknown) {
  const permissions = record(value);
  if (Object.keys(permissions).length !== 1) return;
  const files = Object.entries(record(permissions.fileSystem));
  if (!files.length) return;
  const lines: string[] = [];
  for (const [key, paths] of files) {
    if ((key !== "write" && key !== "read") || !Array.isArray(paths) || !paths.length) return;
    for (const path of paths) {
      if (!content(path) || /[\r\n\t\ufeff]/u.test(path)) return;
      lines.push((key === "write" ? "書き込み先" : "読み取り先") + "\u3000" + path);
    }
  }
  return lines.join("\n");
}

export function approvalPresentation(a: Approval, task?: Pick<Task, "id" | "readGrants"> & Partial<Pick<Task, "executor" | "sessionId">>): ApprovalPresentation {
  const input = record(a.input);
  const meta = record(input.belphApproval);
  const acp = meta.source === "opencode" || (!meta.source && !!input.toolCallId);
  const raw = acp ? record(input.rawInput) : input;
  const action = content(meta.action);
  const network = action === "network";
  const intent = meta.source === "opencode" ? content(meta.intent) : undefined;
  const command = acp || network || action === "command" || a.toolName === "Bash" ? content(raw.command) : undefined;
  const workspace = acp ? record(input.belphWorkspace) : {};
  const invalidCwd = [input.cwd, workspace.cwd].some(value => value != null &&
    (typeof value !== "string" || value !== value.trim() || invisible.test(value) || /\p{Cc}/u.test(value)));
  const cwd = invalidCwd ? undefined : content(workspace.cwd) ?? (meta.source === "codex" || command ? content(input.cwd) : undefined);
  const repeat = acp && cwd && a.taskId != null && a.requester === "worker" &&
    (!action || action === "read") && (!intent || intent === "read")
    ? content(input.belphRepeatRead) : undefined;
  const reported = content(meta.target);
  const file = acp ? content(raw.filepath) : content(input.file_path);
  const conflict = !!((file && reported && file !== reported) || (file && repeat && file !== repeat) ||
    (reported && repeat && reported !== repeat) || (!network && command && reported && command !== reported));
  const legacy = !action && !conflict ? repeat ?? file : undefined;
  const actual = !conflict && (action ? reported : command ?? legacy);
  const repeatFile = repeat && !command && repeat === actual ? repeat : undefined;
  const operation = action ?? (command ? "command" : repeatFile ? "read" : legacy ? "file" : undefined);
  const purpose = (action === "file" || action === "path") && !conflict && reported && intent
    ? fileIntents.get(intent) : undefined;
  const title = operation === "command" && input.additionalPermissions != null
    ? "コマンド実行と追加権限" : purpose ?? (operation && labels.get(operation));
  const structured = !!(title && actual);
  const isFile = structured && !command && (action ? ["file", "path", "read", "edit", "delete"].includes(action) : !!legacy);
  const unreadable = invalidCwd || [raw.command, raw.reason, raw.description].some(
    value => value != null && (typeof value !== "string" || invisible.test(value)));
  const acceptsReason = a.taskId != null || meta.source === "mcp";
  const extraScope = input.additionalPermissions != null || input.networkApprovalContext != null;
  const otherActions = input.commandActions != null && (!command || !repeatsCommand(command, input.commandActions));
  const showOriginal = unreadable || !structured || extraScope || otherActions ||
    action === "permissions" || action === "edit" || action === "delete" ||
    (isFile && !repeatFile && action !== "read" && (a.toolName === "Write" || a.toolName === "Edit" ||
      Object.keys(raw).some(key => !["filepath", "parentDir", "file_path"].includes(key))));
  const target = structured && actual ? actual : visibleText(a.summary || a.toolName);
  const access = !unreadable && structured && !otherActions && !acp && input.networkApprovalContext == null &&
    operation === "command" && command === target ? fileAccess(input.additionalPermissions) : undefined;
  const git = !showOriginal && command && operation === "command" && command === target
    ? gitApproval(command, cwd) : undefined;
  const editTarget = isFile && meta.source === "opencode" && operation === "file" && intent === "edit" &&
    purpose && cwd && file === target && !showOriginal && a.requester === "worker" && a.status === "pending" &&
    a.taskId === task?.id && task?.executor === "background" && task.sessionId?.startsWith("opencode:")
    ? target : undefined;
  const compareReadId = editTarget ? task?.readGrants?.find(g => g.path === editTarget)?.id : undefined;
  const scopeNote = purpose && intent !== "read" && a.requester === "worker" && task && a.taskId === task.id &&
    task.readGrants?.some(g => g.path === target) ? "再読み込みとは別に確認が必要です。" : undefined;
  const plannedReason = isFile && purpose && (intent === "edit" || intent === "write") && file === target &&
    workspace.relation === "outside" && a.requester === "worker" && a.taskId != null
    ? content(meta.plannedReason) : undefined;
  const previous = a.status === "pending" && meta.source === "opencode" && a.requester === "worker" &&
    a.taskId != null && (!task || a.taskId === task.id) && isFile && cwd && file === target &&
    (workspace.relation === "inside" || workspace.relation === "outside") && !showOriginal
    ? previousDecision(meta) : undefined;
  const reason = content(meta.reason) ?? content(raw.reason) ?? content(raw.description);
  const { allowed, denied } = record(meta.prior);
  const prior = isFile && typeof allowed === "number" && typeof denied === "number" &&
    Number.isSafeInteger(allowed) && Number.isSafeInteger(denied) && allowed >= 0 && denied >= 0 && allowed + denied > 0
    ? { allowed, denied } : undefined;
  const relation = workspace.relation === "outside" ? "作業フォルダー外のパスあり"
    : workspace.relation === "inside" ? "記載パスは作業フォルダー内"
    : workspace.relation === "unknown" ? "記載パスの位置は未確認" : undefined;
  const paths = acp && command ? [...new Set([raw.directories, raw.patterns].flatMap(list =>
    Array.isArray(list) ? list.filter((p): p is string => !!content(p)) : []))] : [];
  // 実行内容以外に申請の原文があるときだけ開ける。照合用の内部項目は既に上で示している。
  const original = Object.fromEntries(Object.entries(input).filter(([key]) =>
    !["belphApproval", "belphWorkspace", "belphRepeatRead"].includes(key)));
  // 長いコマンドや内部 ID が並んでも、追加の許可範囲を原文の先頭で確認できるようにする。
  const scopeFirst = Object.fromEntries(Object.entries(original).filter(([key]) =>
    key === "additionalPermissions" || key === "networkApprovalContext"));
  // 追加の権限や別操作は showOriginal で展開済み。同じコマンドの再掲だけなら省く。
  const justCommand = !showOriginal && structured && command && Object.keys(original).every(key =>
    ["command", "description", "reason", "cwd", "commandActions", "additionalPermissions", "networkApprovalContext"].includes(key));
  if (unreadable && input.belphWorkspace) original.belphWorkspace = input.belphWorkspace;
  // 権限の階層が深い場合は項目ごとに改行する。値と全項目は保持する。
  const rawData = a.input && typeof a.input === "object" && !Array.isArray(a.input)
    ? { ...scopeFirst, ...original } : a.input;
  const details = justCommand ? undefined : visibleText(extraScope
    ? "{\n  " + Object.entries({ ...scopeFirst, ...original })
      .map(([key, value]) => JSON.stringify(key) + ": " + JSON.stringify(value)).join(",\n  ") + "\n}"
    : JSON.stringify(rawData, null, 2) ?? "");
  return {
    title: git?.title ?? title ?? "操作の承認", target, command, git, access, cwd: git?.includesCwd ? undefined : cwd, structured, isFile, showOriginal, acceptsReason, relation, prior, repeatFile, scopeNote,
    plannedReason, previous, editTarget, compareReadId,
    reason: reason !== target && reason !== plannedReason ? reason : undefined,
    paths: paths.length ? paths : undefined,
    scope: meta.source === "codex" && action === "permissions" ? "このターンの間" : undefined,
    details,
  };
}

/** 許可操作がない一覧の見出し。全文・適用範囲は承認画面で確かめる。 */
export function approvalHeadline(a: Approval): string {
  const { git, access, title } = approvalPresentation(a);
  if (access) return title + " · " + access;
  return git ? git.title + " · " + git.subject : a.summary;
}
