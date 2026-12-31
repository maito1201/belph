import { useEffect, useRef, useState } from "react";
import { Check, Copy, GitBranch } from "lucide-react";
import type { BelphClient } from "../api/client";
import type { Task, TaskWorkspace } from "../api/types";
import { canStartTicket, sameWorkspace } from "../lib/taskWorkspace";
import { errorText } from "./board";
import "./workspace.css";

interface Lookup {
  key: string;
  value?: TaskWorkspace | null;
  error?: string;
}

export function useTaskWorkspace(client: BelphClient, task: Task, repoRoot: string | null, run: (f: () => Promise<void>) => Promise<boolean>, waiting = false) {
  const [lookup, setLookup] = useState<Lookup>();
  const [attempt, setAttempt] = useState<{ updatedAt: string; error?: string }>();
  const [revision, setRevision] = useState(0);
  const refresh = () => setRevision(n => n + 1);
  const first = canStartTicket(task);
  const id = task.id;
  // 進捗のたびには調べない。実行中に作業場所が確定する場合、変更が0行でも差分の起点が変わる。
  const key = task.executor !== "background" || task.source === "pr_gate" || task.source === "pr_fix" ? null :
    JSON.stringify([id, task.status, task.sessionId, task.activeRun, task.cwd, first && task.updatedAt, repoRoot, waiting, revision]);
  useEffect(() => {
    if (!key) return;
    let current = true;
    client.getTaskWorkspace(id).then(value => {
      if (value && value.taskId !== id) throw new Error("作業場所のチケットが一致しません。");
      if (current) setLookup({ key, value });
    }).catch(e => {
      if (current) setLookup({ key, error: errorText(e) });
    });
    return () => { current = false; };
  }, [client, id, key]);
  const result = key === lookup?.key ? lookup : undefined;
  // 同じ仕事の確認中は開いた情報を保つ。作成の選択肢は古い候補で開始できないようにする。
  const loading = key != null && !result;
  const location = loading && lookup?.value?.taskId === id ? lookup.value : result?.value;
  const available = first && location?.state === "available" ? location : undefined;
  const bound = location && location.state !== "available" ? location : undefined;
  const missing = location?.state === "missing";
  const current = first && attempt?.updatedAt === task.updatedAt ? attempt : undefined;
  const submitted = !!current && !current.error;
  const start = async (message: string, choice: TaskWorkspace | null) => {
    if (!first || submitted || loading || result?.error || missing) return false;
    setAttempt(undefined);
    const updatedAt = task.updatedAt;
    let failed = false;
    const ok = await run(async () => {
      try {
        await client.startTicket(id, updatedAt, message, choice);
        setAttempt({ updatedAt });
      } catch (error) {
        failed = true;
        setAttempt({ updatedAt, error:errorText(error) });
      }
    });
    // 作成には成功して、実行役の起動だけが失敗することがある。
    if (failed) refresh();
    return ok && !failed;
  };
  return { first, available, bound, missing, loading, error:result?.error, refresh, start,
    submitted, startError:current?.error, clearError:() => setAttempt(undefined) };
}

export type WorkspaceView = ReturnType<typeof useTaskWorkspace>;

export function workspaceChanged(view: WorkspaceView, task: Task, choice?: TaskWorkspace) {
  return !view.loading && !view.bound && !view.error && !!choice &&
    (choice.updatedAt !== task.updatedAt || !view.available || !sameWorkspace(choice, view.available));
}

export function WorkspaceChoice({ view, selected, change, disabled, changed }: {
  view: WorkspaceView;
  selected?: TaskWorkspace;
  change(value?: TaskWorkspace): void;
  disabled: boolean;
  changed: boolean;
}) {
  if (changed) return <p className="workspace-problem" role="alert">
    作業場所の候補が変わりました。指示は送信していません。{" "}
    <button type="button" className="link-btn" disabled={disabled} onClick={() => {
      change();
      view.refresh();
    }}>選び直す</button>
  </p>;
  const w = view.available;
  if (!w) return null;
  return <section className="workspace-choice">
    <label><input type="checkbox" checked={!!selected} disabled={disabled}
      onChange={e => change(e.target.checked ? w : undefined)} />このチケット専用の作業場所を作る</label>
    {selected && <div className="workspace-preview">
      <dl>
        <dt>起点</dt><dd><bdi>{w.source}</bdi> · <bdi>{w.base}</bdi> <code>{w.commit.slice(0,8)}</code></dd>
        <dt>作成先</dt><dd><bdi>{w.root}</bdi></dd>
        <dt>ブランチ</dt><dd><bdi>{w.branch}</bdi></dd>
      </dl>
      <p>未コミットの変更は含みません。</p>
    </div>}
  </section>;
}

function CopyValue({ name, value }: { name: string; value: string }) {
  const [status, setStatus] = useState<"copied" | "failed">();
  const text = useRef<HTMLElement>(null);
  useEffect(() => {
    if (status !== "copied") return;
    const timer = setTimeout(() => setStatus(undefined), 2000);
    return () => clearTimeout(timer);
  }, [status]);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(value);
      setStatus("copied");
    } catch {
      if (text.current) window.getSelection()?.selectAllChildren(text.current);
      setStatus("failed");
    }
  };
  return <><dt>{name}</dt><dd>
    <bdi ref={text} dir="ltr">{value}</bdi>
    <button type="button" className="icon-btn" aria-label={name + "をコピー"} title={name + "をコピー"} onClick={copy}>
      {status === "copied" ? <Check aria-hidden /> : <Copy aria-hidden />}
    </button>
    {status && <span role="status" className={status === "copied" ? "sr-only" : "inline-error"}>
      {status === "copied" ? name + "をコピーしました" : "コピーできませんでした。選択した文字をコピーしてください。"}
    </span>}
  </dd></>;
}

export function WorkspaceLocation({ view, waiting }: { view: WorkspaceView; waiting?: boolean }) {
  const w = view.bound;
  if (view.error) return <p role="alert" className="workspace-problem">
    作業場所を取得できません。{view.error} <button type="button" className="link-btn" onClick={view.refresh}>再確認</button>
  </p>;
  if (!w) return null;
  const values = <dl>
    {w.root && <CopyValue key={w.root} name="フォルダー" value={w.root} />}
    {w.branch && <CopyValue key={w.branch} name="ブランチ" value={w.branch} />}
  </dl>;
  if (waiting) return <section className="workspace-location workspace-wait">
    <p>元のフォルダーとブランチを自動で確認しています。期限内に戻れば、1回だけ再開します。</p>
    {values}
  </section>;
  if (view.missing) return <section className="workspace-location workspace-problem">
    <p role="alert">フォルダーとブランチを元に戻してから再確認してください。</p>
    {values}
    <button className="btn btn-s" type="button" disabled={view.loading} onClick={view.refresh}>作業場所を再確認</button>
  </section>;
  return <details className="workspace-location">
    <summary><GitBranch size={15} aria-hidden />{w.state === "detected" ? "実行役が作成した作業場所" : "専用の作業場所"}
      <bdi>{w.branch}</bdi>
    </summary>
    {values}
  </details>;
}
