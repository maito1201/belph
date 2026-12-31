import { describe, expect, it } from "vitest";
import { gitApproval } from "./gitApproval";

const exe = String.raw`C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe`;
const wrap = (body: string) => `"${exe}" -Command '${body}'`;
const list = "git -C D:/books/shop worktree list";
const add = "git -C D:/books/shop -c core.autocrlf=input worktree add -b orders D:/books/orders main";
const checks = "git worktree list\ngit rev-parse --show-toplevel\ngit status --short";
const current = "作業フォルダーのリポジトリ";

describe("承認で作業ツリーの操作名と対象だけを説明する", () => {
  it("一覧の対象を -C で指定した場合と、作業フォルダーの場合を分ける", () => {
    const title = "作業ツリーの一覧を確認";
    expect(gitApproval("git worktree list")).toEqual({ title, subject: current });
    expect(gitApproval(list)).toEqual({ title, subject: "Git の実行場所　D:/books/shop" });
    expect(gitApproval("git -C D:/books/shop/src worktree list")?.subject).toBe("Git の実行場所　D:/books/shop/src");
    expect(gitApproval(wrap(list))).toEqual(gitApproval(list));
    const single = String.raw`"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe" -Command '${list}'`;
    expect(gitApproval(single)).toEqual(gitApproval(list));
  });

  it("新しいブランチ、作成先、起点、Git の実行場所を原文のまま区別する", () => {
    const expected = {
      title: "新しいブランチで作業ツリーを作成",
      subject: "作成先　D:/books/orders",
      detail: "ブランチ　orders · 起点　main · Git の実行場所　D:/books/shop",
    };
    expect(gitApproval(wrap(add))).toEqual(expected);
    expect(gitApproval(add)).toEqual(expected);
    expect(gitApproval("git worktree add -b orders/check-2 D:/books/.worktrees/Orders origin/main")).toEqual({
      ...expected, subject: "作成先　D:/books/.worktrees/Orders",
      detail: "ブランチ　orders/check-2 · 起点　origin/main · " + current,
    });
  });

  it("Windows PowerShell ではドライブの分からない実行場所や作成先を補わない", () => {
    for (const body of [list.replace("D:", ""), add.replace("D:/books/orders", "/books/orders")]) {
      expect(gitApproval(wrap(body))).toBeUndefined();
    }
  });

  it("コマンドと同じ本体の再掲だけを許し、別の操作や対象があれば要約しない", () => {
    const command = wrap(list);
    for (const repeated of [command, list]) {
      expect(gitApproval(command, undefined, [{ type: "unknown", command: repeated }])).toEqual(gitApproval(list));
    }
    for (const actions of [
      [{ type: "read", command: list, path: "D:/books/stock" }],
      [{ type: "unknown", command: list, path: "D:/books/stock" }],
      [{ type: "other", command: list }], [{ command: list }], [{ type: "unknown", command: add }],
      [{ type: "unknown", command: list }, { type: "unknown", command: add }], [null], {}, [],
    ]) expect(gitApproval(command, undefined, actions)).toBeUndefined();
  });

  it("一覧、ルート、変更状況の3行がそろった時だけ、まとめて確認と示す", () => {
    const expected = { title: "作業ツリーと変更ファイルを確認", subject: current };
    for (const body of [checks, checks.replace(/\n/g, "\r\n")]) {
      expect(gitApproval(body)).toEqual(expected);
      expect(gitApproval(wrap(body))).toEqual(expected);
    }
  });

  it("実行ファイルの取り違え、追加オプション、不明な引用符を補完しない", () => {
    for (const command of [
      `powershell.exe -Command '${list}'`,
      `"D:\\books\\powershell.exe" -Command '${list}'`,
      wrap(list).replace("Windows", "books"),
      wrap(list).replace("System32", ".."),
      wrap(list).replace("powershell.exe", "powershell.exe.bak"),
      wrap(list).replace("\\\\", "\\"),
      wrap(list).replace("-Command", "-NoProfile -Command"),
      wrap(list).replace("-Command", "-EncodedCommand"),
      wrap(list).replace(/'/g, '"'),
      wrap(list).slice(0, -1), wrap(wrap(list)), wrap(" " + list), wrap(list) + " git status",
      `& ${wrap(list)}`, `'${list}'`, '"git" worktree list', "git.exe worktree list",
    ]) expect(gitApproval(command), command).toBeUndefined();
  });

  it("別操作、行の増減、展開やリダイレクトを含む本体は一部だけ要約しない", () => {
    for (const body of [
      "", "git status --short", "git rev-parse --show-toplevel", "git worktree list --porcelain",
      "git worktree prune", "git worktree remove D:/books/orders", "echo git worktree list",
      list + "; git status", list + " && git status", list + " | more", list + " > D:/books/log",
      list + " # orders", list + "\n", list + "\0", list + "\u202e", list + "\r",
      checks + "\ngit status", checks.replace(" --short", ""), checks.split("\n").reverse().join("\n"),
      checks.replace("\n", " ; "), checks.replace("git status", "git -C D:/books/orders status"),
      "git -C D:/books/$(orders) worktree list", "git -C $env:BOOKS worktree list",
      "git -C D:/books/\u0060orders worktree list", "git -C %BOOKS% worktree list",
      "git -C 'D:/books/shop' worktree list", 'git -C "D:/books/shop" worktree list',
    ]) {
      expect(gitApproval(body), body).toBeUndefined();
      expect(gitApproval(wrap(body)), body).toBeUndefined();
    }
  });

  it("強制、デタッチ、設定の追加、ブランチ・起点の省略や曖昧な名前を扱わない", () => {
    for (const body of [
      add.replace("-b", "-B"), add.replace("add", "add --force"), add.replace("-b orders", "--detach"),
      add.replace("-b orders", ""), add.replace(" main", ""), add + " --lock",
      add.replace("core.autocrlf=input", "core.hooksPath=D:/books/shop"),
      add.replace("worktree", "-c core.autocrlf=input worktree"),
      add.replace("worktree", "-C D:/books/orders worktree"), add.replace("main", "--force"),
      add.replace("main", "orders~1"), add.replace("main", "origin/../main"),
    ]) expect(gitApproval(wrap(body)), body).toBeUndefined();
    for (const ref of ["HEAD", "-orders", "orders..list", ".orders", "orders.", "orders.lock",
      "orders//list", "orders@{1}", "orders:main", "orders;status", "order\u200bs", "orders*"]) {
      expect(gitApproval(add.replace("-b orders", "-b " + ref)), ref).toBeUndefined();
    }
  });

  it("相対パス、解釈の分かれるパス、予約名は対象にも作成先にも使わない", () => {
    for (const path of ["", ".", "..", "../orders", "D:orders", "D:/", "D:/books/", "D://books",
      "//books/orders", "D:/books/./orders", "D:/books/../orders", "D:/books/.git", "D:/books/aux.txt",
      "D:/books/orders.", "D:/book shop", "D:/books\\orders", "D:/books:orders", "D:/books/*",
      "D:/books/\u2066orders", "D:/books/\torders", "D:/books/" + "x".repeat(4096)]) {
      expect(gitApproval(list.replace("D:/books/shop", path)), path).toBeUndefined();
      expect(gitApproval(wrap(add.replace("D:/books/orders", path))), path).toBeUndefined();
    }
  });
});
