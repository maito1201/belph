import { GitPullRequest, Info, ListChecks, ScanSearch } from "lucide-react";
import { useState } from "react";
import type { BelphClient } from "../api/client";
import type { ChecksView, Snapshot } from "../api/types";
import { StatusIcon } from "../components/icons";
import { STATUS_LABEL } from "./board";
import { buildPipeline, REVIEW_LABEL, type DevRow, type StageCell } from "./dev";
import PhaseRulesEditor from "./PhaseRulesEditor";
import StageChecks, { CELL_LABEL, CellMark, cellTone } from "./StageChecks";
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
const lineOf = (row: DevRow) => {
  const t = row.task;
  if (t.status === "needs_you") return t.needs ?? t.statusLine;
  if (t.status === "blocked" && !row.gate) return t.blocker ?? t.statusLine;
  if (row.fix && row.review === "fixing") return row.fix.statusLine || `#${row.fix.id} で修正中`;
  if (row.gate && row.gate.id !== t.id && row.review === "needsYou") return row.gate.needs ?? row.gate.blocker ?? row.gate.statusLine;
  // 終わったチケットは結果の1行目（レビューならマージ可否と根拠）
  return t.status === "done" ? (t.result ?? "").split("\n")[0] : t.statusLine;
};

/** 段階の名前の下に出す短い文（満たした数・レビューの様子） */
function cellText(c: StageCell, row: DevRow): string {
  if (c.state === "skipped") return "";
  if (c.verifier === "reviewer" && row.review && c.state !== "upcoming") return REVIEW_LABEL[row.review];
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

  const row = (r: DevRow) => {
    const t = r.task;
    const open = picked?.id === t.id;
    const line = lineOf(r);
    return (
      <li key={t.id} className={`dev-row dev-row-${t.status}${open ? " is-open" : ""}${r.closed ? " is-closed" : ""}${r.attention ? " is-attention" : ""}`}>
        <div className="dev-row-grid">
          <button
            type="button"
            className="dev-row-main"
            aria-expanded={open}
            aria-label={`#${t.id} ${t.title}（${STATUS_LABEL[t.status]}）の受け入れ要件を見る`}
            onClick={() => pick(t.id, null)}
          >
            <span className="dev-row-top">
              <StatusIcon status={t.status} size={14} />
              <span className="dev-row-id num">#{t.id}</span>
              {r.pr && (
                <span className="pill mono dev-row-pr">
                  <GitPullRequest aria-hidden="true" />
                  {r.pr.label}
                </span>
              )}
              {r.pr && r.pr.rounds > 0 && <span className="pill num">修正 {r.pr.rounds}回</span>}
            </span>
            <span className="dev-row-title">{r.gate?.id === t.id ? (r.pr?.title ?? t.title) : t.title}</span>
            {line && <span className="dev-row-line">{line}</span>}
          </button>
          <ol className="dev-steps" aria-label={`#${t.id} が踏む段階`}>
          {r.cells.map((c, i) => {
            const tone = cellTone(c);
            const live = c.state === "active" && (c.verifier === "reviewer" ? r.review === "checking" || r.review === "fixing" : t.status === "running");
            const text = cellText(c, r);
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
                <span className={`dev-cell-text num${c.verifier === "reviewer" && r.review && c.state !== "upcoming" ? ` ck-review-${r.review}` : ""}`}>{text}</span>
              </button>
              </li>
            );
          })}
          </ol>
        </div>
        {open && (
          <div className="dev-row-detail">
            <StageChecks row={r} focus={picked?.phase} onOpenTask={onOpenTask} onOpenUrl={(url) => void link.run(() => client.openUrl(url))} />
          </div>
        )}
      </li>
    );
  };

  return (
    <div className="dev">
      <div className="prv-toolbar">
        <button type="button" className="btn btn-s" aria-expanded={editing} onClick={() => setEditing((v) => !v)}>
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
      {pipe.open.length + pipe.closed.length === 0 && (
        <div className="onboarding-hint">
          <Info width={14} height={14} aria-hidden="true" />
          <p>段階を踏む仕事はまだありません。開発の依頼をアシスタントに渡すと、その仕事が踏む段階を決めてここに並びます。</p>
        </div>
      )}
      <div className="dev-table">
        {pipe.unplanned.length > 0 && (
          <ul className="dev-unplanned" aria-label="段階がまだ決まっていない仕事">
            {pipe.unplanned.map((t) => (
              <li key={t.id}>
                <button type="button" className="dev-unplanned-btn" aria-label={`#${t.id} ${t.title} の段階を決める`} onClick={() => onOpenTask(t.id)}>
                  <StatusIcon status={t.status} size={14} />
                  <span className="dev-row-id num">#{t.id}</span>
                  <span className="dev-row-title">{t.title}</span>
                  <span className="dev-unplanned-note">踏む段階を決めています</span>
                </button>
              </li>
            ))}
          </ul>
        )}
        <ul className="dev-rows" aria-label="進行中の仕事">
          {pipe.open.map(row)}
        </ul>
        {pipe.closed.length > 0 && (
          <>
            <h2 className="dev-sub">
              完了 <span className="num">{pipe.closed.length}</span>
            </h2>
            <ul className="dev-rows" aria-label="完了した仕事">
              {pipe.closed.map(row)}
            </ul>
          </>
        )}
      </div>
    </div>
  );
}
