import { describe, expect, it } from "vitest";
import type { Approval } from "../api/types";
import { approvalHeadline, approvalPresentation } from "./approval";

const approval = (toolName: string, input: unknown): Approval => ({
  id: "a",
  taskId: null,
  requester: "worker",
  toolName,
  input,
  summary: "",
  status: "pending",
  createdAt: "2026-10-13T00:00:00+09:00",
  decidedAt: null,
});

describe("元の入力の表示", () => {
  it("起動時の作業フォルダーと依頼の全文を併記する", () => {
    const input = {
      toolCallId: "lookup",
      belphWorkspace: { cwd: "/books", relation: "outside" },
      rawInput: { directories: ["/orders"], patterns: ["/orders/**"], command: "ls /orders" },
    };
    const detail = approvalPresentation(approval("OpenCode", input));
    expect(detail.cwd).toBe("/books");
    expect(detail.relation).toContain("作業フォルダー外");
    expect(JSON.parse(detail.details!)).toEqual({ toolCallId: "lookup", rawInput: input.rawInput });
  });

  it("Bash は複数行のコマンドを省略せずに返す", () => {
    expect(approvalPresentation(approval("Bash", { command: "cd repo\nrm -rf build", description: "x" })).target).toBe(
      "cd repo\nrm -rf build",
    );
  });

  it("それ以外は入力の JSON を整形して返す", () => {
    expect(approvalPresentation(approval("mcp__slack__send", { channel: "#dev", text: "hi" })).details).toBe(
      '{\n  "channel": "#dev",\n  "text": "hi"\n}',
    );
  });
});

describe("approvalPresentation", () => {
  const file = "/shop/catalog.csv";
  const meta = { source: "opencode", action: "file", target: file, prior: { allowed: 3, denied: 1 } };
  const input = { toolCallId: "lookup", rawInput: { filepath: file, parentDir: "/shop" },
    belphWorkspace: { cwd: "/checkout", relation: "outside" }, belphApproval: meta };
  const view = (raw: object) => approvalPresentation({ ...approval("OpenCode", raw), taskId: 12, summary: "/shop" });

  it("照合は同じ仕事で再読を許可した一つの編集だけに限る", () => {
    const edit = { ...input, belphApproval:{ ...meta, intent:"edit" } };
    const a = { ...approval("/shop", edit), taskId:12, summary:"/shop" };
    const task = { id:12, executor:"background" as const, sessionId:"opencode:shop",
      readGrants:[{ id:"only", path:file, uses:1 }] };
    expect(approvalPresentation(a, task).compareReadId).toBe("only");
    for (const changed of [{id:7}, {sessionId:"codex:shop"}, {executor:"human" as const},
      {readGrants:[{ id:"other", path:"/shop/stock.csv", uses:1 }]}]) {
      expect(approvalPresentation(a, {...task, ...changed}).compareReadId).toBeUndefined();
    }
    for (const raw of [{ ...edit, rawInput:{...edit.rawInput,command:"cat catalog.csv"} },
      { ...edit, belphApproval:{ ...meta, intent:"write" } }, { ...edit, belphApproval:{...meta, target:"/shop/stock.csv"} }]) {
      expect(approvalPresentation({...a, input:raw}, task).compareReadId).toBeUndefined();
    }
  });

  it("親フォルダーを対象とせず、不明な操作を読み取りと断定しない", () => {
    const result = view({ ...input, belphRepeatRead: file });
    expect(result).toMatchObject({ target: file, isFile: true, prior: meta.prior, title: "ファイル操作（種類未確認）" });
    expect(result.relation).toContain("フォルダー外");
    expect(result.repeatFile).toBeUndefined();
  });

  it("対象が異なる、または複数・未確定なら原文を開き、再読み込みと履歴を提示しない", () => {
    for (const target of ["/shop/other.csv", undefined]) {
      const result = view({ ...input, belphApproval: { ...meta, action: "read", target }, belphRepeatRead: file });
      expect(result.showOriginal).toBe(true);
      expect(result.details).toContain(file);
      expect(result.repeatFile).toBeUndefined();
      expect(result.prior).toBeUndefined();
    }
    const mixed = view({ ...input, rawInput: { filepath: file, command: "books add" }, belphApproval: { action: "other", source: "opencode" } });
    expect(mixed.structured).toBe(false);
    expect(mixed.details).toContain("books add");
  });

  it("実行役の編集理由をパスと操作が一致する場合だけ表示する", () => {
    const plannedReason = "返品分を引いた在庫数に直します。";
    const plan = { ...meta, intent: "edit", plannedReason };
    const data = { ...input, belphApproval: plan };
    expect(view(data).plannedReason).toBe(plannedReason);
    for (const invalid of [{ intent: "read" }, { target: "/shop/other" }, { source: "mcp" }, { intent: undefined }]) {
      expect(view({ ...data, belphApproval: { ...plan, ...invalid } }).plannedReason).toBeUndefined();
    }
    expect(view({ ...input, plannedReason }).plannedReason).toBeUndefined();
  });

  it("直前の判断を今回の理由・許可範囲・原文から分ける", () => {
    const previous = { action:"file", intent:"edit", decision:"deny", feedback:"在庫表は変更しない", plannedReason:"返品分を除きます。" };
    const read = { ...meta, action:"read", previous };
    const request = { ...input, belphApproval:read, belphRepeatRead:file };
    const result = view(request);
    expect(result.previous).toEqual({ summary:"前回は編集のためのアクセスを却下", feedback:previous.feedback, plannedReason:previous.plannedReason });
    expect(result.plannedReason).toBeUndefined();
    expect(result.details).not.toContain(previous.feedback);
    expect(result.repeatFile).toBe(file);
    const allow = view({ ...input, belphApproval:{ ...meta, intent:"write", previous:{ ...previous, decision:"allow" } } });
    expect(allow.previous?.summary).toContain("許可");
    expect(allow.previous?.feedback).toBeUndefined();
    expect(allow.repeatFile).toBeUndefined();
    const wasRead = view({ ...input, belphApproval:{ ...meta, intent:"edit", previous:{ ...previous, action:"read", intent:"read" } } });
    expect(wasRead.previous?.plannedReason).toBeUndefined();
  });

  it("同名・未照合の依頼、未知の判断、実行役以外には前回の判断を出さない", () => {
    const previous = {action:"read", decision:"allow"};
    const read = {...meta, action:"read", previous};
    for (const change of [{ source:"mcp" }, { target:"/other/catalog.csv" }, { action:"file" }, { intent:"edit" },
      {previous:{ ...previous, decision:"pending" }}, {previous:{ ...previous, action:"other" }}]) {
      expect(view({ ...input, belphApproval:{ ...read, ...change } }).previous).toBeUndefined();
    }
    const data = { ...input, belphApproval:read };
    expect(view({ ...data, belphWorkspace:{ cwd:"/checkout", relation:"unknown" } }).previous).toBeUndefined();
    expect(view({ ...input, rawInput:{ ...input.rawInput, previous } }).previous).toBeUndefined();
    const current = { ...approval("OpenCode",data), taskId:12 };
    expect(approvalPresentation(current, {id:13}).previous).toBeUndefined();
    expect(approvalPresentation({...current, requester:"secretary"}).previous).toBeUndefined();
    expect(approvalPresentation({...current, status:"allowed"}).previous).toBeUndefined();
  });

  it("同一チケット・同一パスで照合済みの編集にだけ再確認の理由を出す", () => {
    const task = { id: 12, readGrants: [{ id: "inventory", path: file, uses: 1 }] };
    const edit = { ...approval("OpenCode", { ...input, belphApproval: { ...meta, intent: "edit" } }), taskId: task.id };
    expect(approvalPresentation(edit, task).scopeNote).toContain("再読み込み");
    expect(approvalPresentation(edit, { ...task, id: 13 }).scopeNote).toBeUndefined();
    expect(approvalPresentation(edit, { ...task, readGrants: [] }).scopeNote).toBeUndefined();
    expect(approvalPresentation({ ...edit, input }, task).scopeNote).toBeUndefined();
  });

  it("コマンドの先頭と後半を分けず、理由も範囲もそのまま読む", () => {
    const command = "books test\nbooks publish";
    const result = approvalPresentation({ ...approval("Bash", { command }), summary: "books test" });
    expect(result.target).toBe(command);
    expect(result.details).toBeUndefined();
    const acp = view({ ...input, rawInput: { command, directories: ["/shop"], patterns: ["/shop/**"] },
      belphApproval: { source: "opencode", action: "command", target: command, reason: "更新" } });
    expect(acp).toMatchObject({ target: command, paths: ["/shop", "/shop/**"], reason: "更新" });
    const unresolved = approvalPresentation(approval("Bash", { command, belphApproval: { source: "codex", action: "command" } }));
    expect(unresolved.showOriginal).toBe(true);
    expect(unresolved.details).toContain("books publish");
  });

  it("パスと操作を別々に照合し、書き込みや検索で再読み込みを選べない", () => {
    for (const [intent, label] of [["edit", "編集"], ["write", "書き込み"], ["glob", "ファイル名"], ["grep", "ファイル内容"]]) {
      const data = { ...input, belphRepeatRead: file, belphApproval: { ...meta, intent } };
      expect(view(data).title).toContain(label);
      expect(view(data).repeatFile).toBeUndefined();
      expect(view({ ...data, belphApproval: { ...meta, action: "read", intent } }).repeatFile).toBeUndefined();
    }
    expect(view({ ...input, intent: "edit" }).title).toContain("種類未確認");
    expect(view({ ...input, belphApproval: { ...meta, source: "mcp", intent: "edit" } }).title).toContain("種類未確認");
  });

  it("フォルダー自身を指定しただけでは再読み込みを選べない", () => {
    const folder = view({ ...input, rawInput: { filepath: "/shop", parentDir: "/shop" },
      belphApproval: { ...meta, action: "path", target: "/shop" }, belphRepeatRead: "/shop" });
    expect(folder).toMatchObject({ title: "パス指定（種類未確認）", target: "/shop", prior: meta.prior });
    expect(folder.repeatFile).toBeUndefined();
  });

  it("制御文字を含む対象をそのままコマンドやパスに見せない", () => {
    const bidi = "/shop/\u202ecatalog";
    const result = view({ ...input, rawInput: { filepath: bidi }, belphApproval: { ...meta, target: bidi } });
    expect(result.showOriginal).toBe(true);
    expect(result.details).toContain("\\u202e");
    expect(result.details).not.toContain(bidi);
  });

  it("対象が読めても作業先や接続時の実行内容が読めなければ原文を示す", () => {
    for (const data of [
      { cwd: "/shop/\u202eorders", command: "git status" },
      { command: "git fetch \u202eorders", belphApproval: { source: "codex", action: "network", target: "books.example" } },
    ]) {
      const result = approvalPresentation(approval("Bash", data));
      expect(result.showOriginal).toBe(true);
      expect(result.details).toContain("\\u202eorders");
    }
  });

  it("接続先、起動コマンド、権限の有効期間を混同しない", () => {
    const network = approvalPresentation(approval("Codex", { command: "git fetch", belphApproval: {
      source: "codex", action: "network", target: "books.example" } }));
    expect(network).toMatchObject({ target: "books.example", command: "git fetch", isFile: false });
    const permission = approvalPresentation(approval("Codex", { permissions: { write: ["/shop"] },
      belphApproval: { source: "codex", action: "permissions" } }));
    expect(permission.scope).toBe("このターンの間");
    expect(permission.showOriginal).toBe(true);
    expect(permission.details).toContain("/shop");
  });
});

describe("作業場所の承認は要約と原文を分ける", () => {
  const command = "git -C D:/books/shop worktree add -b stock D:/books/stock main";
  const input = { command, cwd:"D:/books/shop", commandActions:[{command, type:"unknown"}],
    belphApproval:{source:"codex",action:"command",target:command} };
  it("同一の作業場所も原文も二重に出さず、別の実行場所や追加の情報は残す", () => {
    const a = {...approval("Bash",input),summary:"Bash: …"};
    expect(approvalHeadline(a)).toBe("新しいブランチで作業ツリーを作成 · 作成先　D:/books/stock");
    const info = approvalPresentation(a);
    expect(info.target).toBe(command);
    expect(info.git?.detail).toBe("ブランチ　stock · 起点　main · 作業フォルダー　D:/books/shop");
    expect(info.cwd).toBeUndefined();
    expect(info.details).toBeUndefined();
    const other = approvalPresentation(approval("Bash",{...input, cwd:"D:/books", turnId:"demo"}));
    expect(other.git?.detail).toContain("Git の実行場所　D:/books/shop");
    expect(other.cwd).toBe("D:/books");
    expect(other.details).toContain("turnId");
  });
  it("別操作や追加の権限、通信先、矛盾を原文まで開いて示す", () => {
    for (const patch of [
      { commandActions:[...input.commandActions, { command:"pnpm run stock" }] },
      { commandActions:[{ type:"unknown", command:"pnpm run stock" }] },
      { commandActions:[{ type:"unknown", command, path:"D:/books/catalog" }] },
      { commandActions:[{ type:"read", command, path:"D:/books/catalog" }] },
      { commandActions:[{ type:"other", command }] },
      { command:command + "\npnpm run stock" },
      { additionalPermissions:{fileSystem:{write:["D:/books/catalog"]}} }, { networkApprovalContext:{host:"books.example"} },
    ]) {
      const info = approvalPresentation(approval("Bash", { ...input, ...patch }));
      expect(info.git).toBeUndefined();
      expect(info.showOriginal).toBe(true);
      expect(JSON.parse(info.details!)).toMatchObject(patch);
    }
    const network = { ...input, belphApproval:{...input.belphApproval, action:"network", target:"books.example"} };
    expect(approvalPresentation(approval("Bash", network)).git).toBeUndefined();
  });
  it("権限の全対象を示せる場合だけ読み書きの対象を列挙する", () => {
    const files = { read:["D:/books/A  B","D:/books/shop"],write:["D:/books/stock"] };
    const scope = (additionalPermissions: object) => approvalPresentation(approval("Bash", { ...input, additionalPermissions }));
    const result = scope({fileSystem:files});
    expect(result.access).toBe("読み取り先　D:/books/A  B\n読み取り先　D:/books/shop\n書き込み先　D:/books/stock");
    expect(JSON.parse(result.details!).additionalPermissions).toEqual({fileSystem:files});
    for (const extra of [{fileSystem:files,network:{enabled:true}}, {fileSystem:{...files,other:[]}},
      {fileSystem:{read:["D:/books/\u202e"]}}, {fileSystem:{write:[null]}}]) {
      const unknown = scope(extra);
      expect(unknown.access).toBeUndefined();
      expect(unknown.showOriginal).toBe(true);
      expect(unknown.details).toContain("additionalPermissions");
    }
  });
  it("作業フォルダー内の連続空白は残し、制御文字がある時は原文に切り替える", () => {
    const cwd = "D:/books/A  B";
    const request = (cwd:string) => approvalPresentation(approval("Bash", { command:"git worktree list", cwd }));
    expect(request(cwd).git?.subject).toBe("作業フォルダー　" + cwd);
    expect(request(cwd).details).toBeUndefined();
    for (const special of ["\u202e", "\n", "\t", "\ufeff"]) {
      const info = request("D:/books/" + special + "stock");
      expect(info.git).toBeUndefined();
      expect(info.cwd).toBeUndefined();
      expect(info.showOriginal).toBe(true);
      expect(info.details).toContain("stock");
    }
  });
  it("Git 以外のコマンドも同じ全文の再掲だけなら二重に表示しない", () => {
    const command = "pnpm run stock";
    const simple = { command, commandActions:[{ type:"unknown", command }] };
    const request = (data:object) => approvalPresentation(approval("Bash", { ...simple, ...data }));
    const plain = request({});
    expect(plain.target).toBe(command);
    expect(plain.showOriginal).toBe(false);
    expect(plain.details).toBeUndefined();
    expect(request({ commandActions:[{ type:"unknown", command:"pnpm run orders" }] }).showOriginal).toBe(true);
    expect(request({ additionalPermissions:{fileSystem:{write:["D:/books/stock"]}} }).showOriginal).toBe(true);
  });
  it("日本語の単純な絶対パスを作業場所として表示し、相対パスや別ホストは推測しない", () => {
    const list = (root:string) => approvalPresentation(approval("Bash",{command:"git -C " + root + " worktree list"}));
    expect(list("/書店/在庫").git?.subject).toBe("Git の実行場所　/書店/在庫");
    expect(list("D:/書店/在庫").git?.subject).toBe("Git の実行場所　D:/書店/在庫");
    for (const root of ["//server/stock","../books","/shop/../ware","/shop/abc?"]) expect(list(root).git).toBeUndefined();
  });
});
