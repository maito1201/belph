import { GitPullRequest, Info, ListChecks, ScanSearch } from "lucide-react";
import { useState } from "react";
import type { BelphClient } from "../api/client";
import type { ChecksView, Snapshot, Task } from "../api/types";
import { handlingStep, taskWaitReason } from "../lib/overview";
import { StatusIcon } from "../components/icons";
import { automaticStep, blockerReason, buildBoard, compareOpen, planRequest, STATUS_LABEL } from "./board";
import { guidance } from "./TaskBrief";
import { buildPipeline, type DevRow, type StageCell } from "./dev";
import PhaseRulesEditor from "./PhaseRulesEditor";
import StageChecks, { CELL_LABEL, CellMark, cellTone } from "./StageChecks";
import { reviewLabel, reviewPriority, type ReviewDisplay } from "./reviewPriority";
import "./dev.css";
import "./pr.css";
import { useAction } from "./useAction";

export interface PhaseViewProps {
  snapshot: Snapshot;
  client: BelphClient;
  /** 受け入れ要件の結果（読み込み中は null） */
  checks: ChecksView | null;
  onOpenTask(id: number): void;
}

/** 行に出す一言: 人に求めていること・止まっている理由・今の様子 */
const lineOf = (t: Task, row: DevRow | null) => {
  if (t.status === "needs_you") return planRequest(t)?.text || t.needs || t.statusLine;
  if (t.status === "blocked" && !row?.gate) return blockerReason(t.blocker ?? "") || t.statusLine;
  if (row?.fix && row.review === "fixing") return row.fix.statusLine || `#${row.fix.id} で修正中`;
  if (t.status === "running") return t.statusLine || t.activity;
  if (t.status === "todo" && !row) return t.statusLine || "段階の決定待ち";
  // 終わったチケットは結果の1行目（レビューならマージ可否と根拠）
  return t.status === "done" ? (t.result ?? "").split("\n")[0] : t.statusLine;
};

/** 段階の名前の下に出す短い文（満たした数・レビューの様子） */
function cellText(c: StageCell, review?: ReviewDisplay): string {
  if (c.state === "skipped") return "";
  if (c.verifier === "reviewer" && review && c.state !== "upcoming") {
    if (review === "mergeable" && !c.stale && c.human > 0) return "要確認";
    return review === "handling" ? "対応中" : reviewLabel[review];
  }
  if (c.items.length === 0) return c.state === "passed" ? "済み" : "";
  if (c.state === "upcoming") return `${c.items.length} 項目`;
  return c.unrecorded ? "済み" : `${c.ok}/${c.items.length}`;
}

/**
 * 開発ビュー。1行＝1つの仕事。段階の並びは仕事ごとに違い、行はその仕事が踏む段階を左から順に描く。どの段階まで済んだかと、
 * 今の段階の受け入れ要件をいくつ満たしたかが行で分かり、行を開くと項目ごとの結果と根拠が出る。
 * PR のレビューは「別のレビュアーが確かめる段階」として同じ行に載る。段階の並びを変えるのは、チケットの詳細から
 */
export default function PhaseView({ snapshot, client, checks, onOpenTask }: PhaseViewProps) {
  const [editing, setEditing] = useState(false);
  const [picked, setPicked] = useState<{ id: number; phase: string | null } | null>(null);
  const link = useAction();
  const library = snapshot.settings.phaseRules;
  const pipe = buildPipeline(snapshot.tasks, library, checks);
  const pick = (id: number, phase: string | null) => setPicked((p) => (p?.id === id && p.phase === phase ? null : { id, phase }));

  // ボードと同じく、同一チケットへの複数の承認依頼は最も古いものを先頭に出す。
  const { approvals } = buildBoard(snapshot.tasks, snapshot.approvals);
  const approvalCount = new Map<number, number>();
  for (const { taskId } of approvals) {
    if (taskId !== null) approvalCount.set(taskId, (approvalCount.get(taskId) ?? 0) + 1);
  }
  const autopilot = snapshot.settings.autopilot;
  const context = (t: Task, r: DevRow | null) => {
    const review = r && reviewPriority(snapshot, r);
    const approval = approvals.find((a) => a.taskId === t.id || a.taskId === r?.gate?.id || a.taskId === r?.fix?.id);
    const handling = handlingStep(snapshot, t);
    const ownQuestion = t.status === "needs_you" && !handling;
    const current = r?.cells[r.at];
    const humanCheck = current?.state === "active" && !current.stale && current.human > 0 && !handling && review?.state !== "handling";
    const attention = !r?.closed && !!(approval || ownQuestion || review?.human || humanCheck);
    const target = approval?.taskId ?? (!ownQuestion && review?.human ? review.taskId : t.id);
    const handled = !attention && !!(handling || review?.state === "handling");
    const status = attention ? "needs_you" : handled ? "running" : t.status;
    const label = approval ? "承認待ち" : handled ? "Belph が対応中" : STATUS_LABEL[status];
    const waitReason = taskWaitReason(snapshot, t);
    const next = handling ?? (t.status === "todo" ? automaticStep(t, autopilot, waitReason) : null);
    const line = approval?.summary || (ownQuestion ? lineOf(t, r) : review?.reason || next || lineOf(t, r));
    const action = !attention ? null : approval ? "操作を確認"
      : planRequest(t)?.manual ? "段階を決める"
      : ownQuestion && guidance({ task: t, approval: false, autopilot, waitReason }).button ? "回答する" : "確認する";
    return { t, r, review, approval, attention, label, target, handled, status, line, action };
  };
  const active = [...pipe.open.map((r) => context(r.task, r)), ...pipe.unplanned.map((t) => context(t, null))]
    .sort((a, b) => {
      if (a.approval && b.approval) return approvals.indexOf(a.approval) - approvals.indexOf(b.approval);
      if (a.approval || b.approval) return a.approval ? -1 : 1;
      if (a.attention && b.attention) return compareOpen(a.t, b.t);
      return Number(b.attention) - Number(a.attention);
    });
  const row = ({ t, r, review, approval, attention, label, target, handled, status, line, action }: ReturnType<typeof context>) => {
    const open = picked?.id === t.id;
    const count = approval ? approvalCount.get(target) ?? 0 : 0;
    const className = `dev-row dev-row-${status}${open ? " is-open" : ""}${r?.closed ? " is-closed" : ""}${attention ? " is-attention" : ""}`;
    const heading = (
      <>
        <span className="dev-row-top">
          <StatusIcon status={status} size={14} />
          <span className="dev-row-id num">#{t.id}</span>
          {attention ? <strong className="dev-attention">{label}{count > 1 && ` ${count}件`}</strong> : (handled || !r) && <span>{label}</span>}
          {r?.pr && (
            <span className="pill mono dev-row-pr">
              <GitPullRequest aria-hidden="true" />
              {r.pr.label}
            </span>
          )}
          {r?.pr && r.pr.rounds > 0 && <span className="pill num">修正 {r.pr.rounds}回</span>}
        </span>
        <span className="dev-row-title">{r?.gate?.id === t.id ? (r.pr?.title ?? t.title) : t.title}</span>
      </>
    );
    if (!r) return (
      <li key={t.id} className={className}>
        <button type="button" className="dev-row-main dev-unplanned-btn"
          aria-label={`#${t.id} ${t.title}${approval ? " の承認依頼を確認" : `（${label}）の詳細を開く`}`}
          aria-describedby={`dev-note-${t.id}`} onClick={() => onOpenTask(t.id)}>
          <span className="dev-row-info">{heading}</span>
          <span className="dev-unplanned-note" id={`dev-note-${t.id}`}>
            {line && <span className="dev-row-line">{line}</span>}
            {action && <span className="dev-action">{action}</span>}
          </span>
        </button>
      </li>
    );
    return (
      <li key={t.id} className={className}>
        <div className="dev-row-grid">
          <div className="dev-row-info">
            <button
              type="button"
              className="dev-row-main"
              aria-expanded={open}
              aria-label={`#${t.id} ${t.title}（${label}）の受け入れ要件を見る`}
              onClick={() => pick(t.id, null)}
            >
              {heading}
              {line && <span className="dev-row-line">{line}</span>}
            </button>
            {action && !open && (
              <button type="button" className="link-btn dev-action" aria-label={`${action} #${target}`} onClick={() => onOpenTask(target)}>
                {action}{target !== t.id && ` #${target}`}
              </button>
            )}
          </div>
          <ol className="dev-steps" aria-label={`#${t.id} が踏む段階`}>
            {r.cells.map((c, i) => {
              const tone = handled && cellTone(c) === "human" ? "now" : cellTone(c);
              const live = c.state === "active" && (c.verifier === "reviewer" ? r.review === "checking" || r.review === "fixing" : t.status === "running");
              const text = cellText(c, review?.state);
              const style = text === "要確認" ? "needsYou" : review?.state;
              // 前後の段階とつなぐ線。済んだ区間は色を付ける
              const reached = c.state === "passed" || c.state === "active";
              return (
                <li key={c.phase}>
                  <button
                    type="button"
                    className={`dev-cell dev-cell-${tone}${reached ? " is-reached" : ""}${i === 0 ? " is-first" : ""}`}
                    aria-label={`#${t.id} ${c.label}: ${CELL_LABEL[tone]}${c.items.length && c.state !== "skipped" && c.state !== "upcoming" ? `（${c.ok}/${c.items.length}）` : ""}`}
                    title={`${c.label}: ${CELL_LABEL[tone]}`}
                    disabled={c.state === "skipped"}
                    onClick={() => pick(t.id, c.phase)}
                  >
                    <CellMark tone={tone} live={live} dim={c.unrecorded} />
                    <span className="dev-cell-label">
                      {c.label}
                      {c.verifier === "reviewer" && <ScanSearch width={10} height={10} aria-hidden="true" />}
                    </span>
                    <span className={`dev-cell-text num${c.verifier === "reviewer" && review && c.state !== "upcoming" ? ` ck-review-${style}` : ""}`}>{text}</span>
                  </button>
                </li>
              );
            })}
          </ol>
        </div>
        {open && (
          <div className="dev-row-detail">
            <StageChecks selectedOnly row={r} focus={picked?.phase} onOpenTask={onOpenTask} onOpenUrl={(url) => void link.run(() => client.openUrl(url))} />
          </div>
        )}
      </li>
    );
  };

  return (
    <div className="dev">
      <div className="prv-toolbar">
        <button type="button" className="link-btn" aria-expanded={editing} onClick={() => setEditing((v) => !v)}>
          <ListChecks aria-hidden="true" />
          段階の型（{library.length}）
        </button>
      </div>
      {editing && <PhaseRulesEditor rules={library} client={client} onClose={() => setEditing(false)} />}
      {link.error && (
        <p className="inline-error" role="alert">
          開けませんでした: {link.error}
        </p>
      )}
      {active.length + pipe.closed.length === 0 && (
        <div className="onboarding-hint">
          <Info width={14} height={14} aria-hidden="true" />
          <p>段階を踏む仕事はまだありません。開発の依頼をアシスタントに渡すと、その仕事が踏む段階を決めてここに並びます。</p>
        </div>
      )}
      {active.length + pipe.closed.length > 0 && (
        <div className="dev-table">
          {active.length > 0 && (
            <ul className="dev-rows" aria-label="進行中の仕事">
              {active.map(row)}
            </ul>
          )}
          {pipe.closed.length > 0 && (
            <details>
              <summary className="dev-sub">
                完了 <span className="num">{pipe.closed.length}</span>
              </summary>
              <ul className="dev-rows" aria-label="完了した仕事">
                {pipe.closed.map((r) => row(context(r.task, r)))}
              </ul>
            </details>
          )}
        </div>
      )}
    </div>
  );
}
