/** 承認画面で原文に添える表示。操作の許可や実行の判定には使わない。 */
type GitApproval = { title: string; subject: string; detail?: string; includesCwd?: boolean };

// Codex からは、実行ファイルの区切りがすべて二重のまま届くことがある。
// 引数や本体の引用符は解釈せず、確認済みの形式だけを外す。
const powershell = String.raw`C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe`.toLowerCase();
const wrappers = new Set([powershell, powershell.replace(/\\/g, "\\\\")]);

function bodyOf(command: string) {
  if (command.startsWith("git ")) return command;
  const wrapper = /^"([^"]+)" -Command '([^']+)'$/u.exec(command);
  if (wrapper && wrappers.has(wrapper[1].toLowerCase())) return wrapper[2];
}

// Codex が同じコマンドをそのまま、または既知のラッパーの本体だけ再掲した形式。
// 操作名・パスなどが別途ある場合は、同じ文字列を含んでいても原文の確認が必要。
export function repeatsCommand(command: string, actions: unknown): boolean {
  if (!Array.isArray(actions) || actions.length !== 1) return false;
  const [action] = actions;
  return action?.type === "unknown" && typeof action.command === "string" &&
    Object.keys(action).every(key => key === "type" || key === "command") &&
    (action.command === command || action.command === bodyOf(command));
}

// 空白・変数・相対指定・特殊な名前など、シェルや OS によって解釈が変わるものは扱わない。
function absolutePath(path: string, windows: boolean) {
  const root = /^(?:[A-Za-z]:)?\//u.exec(path)?.[0];
  if (!root || (windows && root === "/")) return false;
  return path.slice(root.length).split("/").every(part =>
    /^\.?[A-Za-z0-9_\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}-][A-Za-z0-9_.\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ー-]*$/u.test(part) && !part.endsWith(".") &&
    !/^(?:\.git$|(?:con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|$))/iu.test(part));
}

function simpleRef(ref: string) {
  return !ref.includes("..") && ref.split("/").every(part =>
    /^[A-Za-z0-9_][A-Za-z0-9_.-]*$/u.test(part) && !part.endsWith(".") && !/\.lock$/iu.test(part));
}

const current = "作業フォルダーのリポジトリ";
const checks = ["git worktree list", "git rev-parse --show-toplevel", "git status --short"];

export function gitApproval(command: string, cwd?: string, actions?: unknown): GitApproval | undefined {
  if (command.length > 4096) return;
  const body = bodyOf(command);
  if (!body) return;
  if (actions != null && !repeatsCommand(command, actions)) return;
  const windows = body !== command;
  let location = cwd ? "作業フォルダー　" + cwd : current;
  let includesCwd = cwd ? true : undefined;
  if (body === checks.join("\n") || body === checks.join("\r\n")) {
    return { title: "作業ツリーと変更ファイルを確認", subject: location, includesCwd };
  }

  const [git, ...args] = body.split(" ");
  if (git !== "git") return;
  if (args[0] === "-C") {
    if (!args[1] || !absolutePath(args[1], windows)) return;
    if (args[1] !== cwd) {
      location = `Git の実行場所\u3000${args[1]}`;
      includesCwd = undefined;
    }
    args.splice(0, 2);
  }
  if (args.length === 2 && args[0] === "worktree" && args[1] === "list") {
    return { title: "作業ツリーの一覧を確認", subject: location, includesCwd };
  }
  if (args[0] === "-c" && args[1] === "core.autocrlf=input") args.splice(0, 2);
  if (args.length !== 6 || args[0] !== "worktree" || args[1] !== "add" || args[2] !== "-b") return;
  const [, , , branch, target, start] = args;
  if (!simpleRef(branch) || branch === "HEAD" || !absolutePath(target, windows) || !simpleRef(start)) return;
  return {
    title: "新しいブランチで作業ツリーを作成",
    includesCwd,
    subject: `作成先\u3000${target}`,
    detail: `ブランチ\u3000${branch} · 起点\u3000${start} · ${location}`,
  };
}
