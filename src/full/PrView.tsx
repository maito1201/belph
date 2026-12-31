import { Check, CircleAlert, CircleDashed, CircleHelp, ExternalLink, GitMerge, GitPullRequestArrow, Inbox, ListChecks, ScanSearch, Wrench, X, type LucideIcon } from "lucide-react";
import { useEffect, useState } from "react";
import type { BelphClient } from "../api/client";
import type { ChecksView, Snapshot } from "../api/types";
import { buildPipeline, MANUAL_OK, REVIEW_TYPE, type DevRow, type ItemStatus, type StageCell, type StageItem } from "./dev";
import PhaseRulesEditor from "./PhaseRulesEditor";
import { reviewLabel, reviewPriority, type ReviewDisplay } from "./reviewPriority";
import "./pr.css";
import { useAction } from "./useAction";

export interface PrViewProps {
  selectedId?: number;
  consultId?: number | null;
  snapshot: Snapshot;
  client: BelphClient;
  /** 受け入れ要件の結果（読み込み中は null） */
  checks: ChecksView | null;
  onOpenTask(id: number): void;
  onConsult(id: number): void;
}

/** 一覧の優先順。人の返事を待つものを先に出す。 */
const STAGE_ICON: Record<ReviewDisplay, LucideIcon> = {
  needsYou: CircleAlert,
  approval: CircleAlert,
  mergeable: GitPullRequestArrow,
  handling: ScanSearch,
  fixing: Wrench,
  checking: ScanSearch,
  waiting: Inbox,
  shipped: GitMerge,
};
type PrStage = ReviewDisplay | "beforeMerge" | "unconfirmed";
const STAGES: PrStage[] = ["approval", "needsYou", "beforeMerge", "mergeable", "unconfirmed", "handling", "fixing", "checking", "waiting", "shipped"];

const MARK: Record<ItemStatus, { icon: LucideIcon; label: string }> = {
  ok: { icon: Check, label: "満たす" },
  ng: { icon: X, label: "要修正" },
  human: { icon: CircleHelp, label: "要確認" },
  pending: { icon: CircleDashed, label: "未確認" },
};

/** 内訳の並び: 人が見るべき順（要確認 → 要修正 → 満たす → 未確認） */
const DETAIL_ORDER: ItemStatus[] = ["human", "ng", "ok", "pending"];

/** PR のレビューの段階（行が踏む段階のうち、別のレビュアーが確かめるもの） */
const reviewCell = (r: DevRow): StageCell | null => r.cells.find((c) => c.verifier === "reviewer") ?? null;
const reviewOrder = (a: StageItem, b: StageItem) => DETAIL_ORDER.indexOf(a.status) - DETAIL_ORDER.indexOf(b.status);

/**
 * PR ビュー: 左に PR 1本＝1行（様子と項目ごとの結果）、右に選んだ PR の内訳。
 * PR の後も続く仕事の段階は出さない（開発ビューで見る）。レビューや修正を回すのはオートメーションの図で、ここからはレビューの型
 * （仕事に結べない PR を確かめる受け入れ要件）を編集できる。仕事が出した PR は、その仕事が持つレビューの段階で確かめる
 */
export default function PrView({ snapshot, client, checks, onOpenTask, onConsult, selectedId, consultId }: PrViewProps) {
  const library = snapshot.settings.phaseRules;
  const rows = buildPipeline(snapshot.tasks, library, checks).prs
    .map((row) => {
      const priority = reviewPriority(snapshot, row)!;
      let stage: PrStage = priority.state;
      if (stage === "mergeable") {
        if (row.pr?.unconfirmed) stage = "unconfirmed";
        else if (row.pr?.preMerge.length) stage = "beforeMerge";
      }
      return { ...row, priority, stage };
    })
    .sort((a, b) => STAGES.indexOf(a.stage) - STAGES.indexOf(b.stage));
  const link = useAction();
  const [picked, setPicked] = useState<{ id: number; item: string | null } | null>(null);
  const [editing, setEditing] = useState(false);
  const reviewType = library.find((r) => r.phase === REVIEW_TYPE);

  // 選んでいなければ一番上（人が動く行）を出す
  const switching = selectedId != null;
  const selected = switching
    ? rows.find(r => selectedId === r.task.id || selectedId === r.gate!.id || selectedId === r.fix?.id)
    : rows.find(r => r.gate!.id === (picked?.id ?? consultId)) ?? rows[0] ?? null;
  const consulting = consultId != null && consultId === selected?.gate!.id;

  return (
    <div className={`prv${switching ? " is-switching" : consulting ? " is-consulting" : ""}`}>
      <div className="prv-toolbar" hidden={switching}>
        <button type="button" className="link-btn" aria-expanded={editing} onClick={() => setEditing((v) => !v)}>
          <ListChecks aria-hidden="true" />
          レビューの型（{reviewType?.acceptance.filter((a) => a.enabled).length ?? 0}）
        </button>
      </div>
      {editing && <span className="prv-toolbar-note">仕事に結べない PR に使う受け入れ要件です。仕事が出した PR には、その仕事のレビュー要件を使います。</span>}
      {editing && <PhaseRulesEditor rules={library} client={client} initial={REVIEW_TYPE} onClose={() => setEditing(false)} />}
      {link.error && (
        <p className="inline-error" role="alert">
          開けませんでした: {link.error}
        </p>
      )}

      {rows.length === 0 ? (
        <p className="prv-empty">レビュー対象の PR はありません</p>
      ) : (
        <div className="prv-body">
          <ul className="prv-rows" aria-label="PR ごとの状態">
            {rows.map((r) => {
              const gate = r.gate!;
              const pr = r.pr!;
              const review = r.priority.state;
              const cell = reviewCell(r);
              const beforeMerge = r.stage === "beforeMerge";
              const StageIcon = beforeMerge ? CircleHelp : r.stage === "unconfirmed" ? CircleDashed : STAGE_ICON[review];
              const marks = switching || cell?.stale || review === "shipped" || r.stage === "unconfirmed" || gate.result === MANUAL_OK ? [] : cell?.items.filter((i) => i.status === "ng" || i.status === "human").sort(reviewOrder).slice(0, 3) ?? [];
              const isSelected = gate.id === selected?.gate!.id;
              return (
                <li key={gate.id} className={`prv-row${isSelected ? " is-selected" : ""}`}>
                  <button
                    type="button"
                    className="prv-row-main"
                    aria-pressed={switching ? undefined : isSelected}
                    aria-current={switching ? isSelected : undefined}
                    aria-disabled={switching && isSelected}
                    data-ticket={gate.id}
                    aria-label={switching ? undefined : `${pr.label} のレビュー結果を見る`}
                    onClick={() => {
                      if (switching && isSelected) return;
                      setPicked({ id: gate.id, item: null });
                      if (switching) onOpenTask(r.priority.taskId);
                    }}
                  >
                    <span className="prv-row-line">
                      <span className={`prv-stage-pill prv-tone-${beforeMerge ? "needsYou" : r.stage}`}>
                        <StageIcon width={12} height={12} aria-hidden="true" />
                        {beforeMerge ? "マージ前に確認" : r.stage === "unconfirmed" ? "レビュー完了" : reviewLabel[review]}
                      </span>
                      <span className="prv-row-label mono">{pr.label}</span>
                      {review === "fixing" && pr.rounds > 0 && <span className="num">修正 {pr.rounds}回</span>}
                    </span>
                    {pr.title && <span className="prv-row-title">{pr.title}</span>}
                  </button>
                  {marks.length > 0 && (
                    <span className="prv-marks" aria-label={`${pr.label} の項目ごとの結果`}>
                      {marks.map((i) => {
                        const MarkIcon = MARK[i.status].icon;
                        return (
                          <button
                            type="button"
                            key={i.id}
                            className={`prv-mark prv-mark-${i.status}`}
                            title={`${MARK[i.status].label}: ${i.title}`}
                            aria-label={`${pr.label} ${i.title}: ${MARK[i.status].label}`}
                            onClick={() => setPicked({ id: gate.id, item: i.id })}
                          >
                            <MarkIcon width={12} height={12} strokeWidth={2.5} aria-hidden="true" />
                          </button>
                        );
                      })}
                    </span>
                  )}
                </li>
              );
            })}
          </ul>

          {!switching && selected && (
            <PrDetail
              key={selected.gate!.id}
              consulting={consulting}
              row={selected}
              focus={picked?.id === selected.gate!.id ? picked.item : null}
              onOpenTask={onOpenTask}
              onConsult={(id) => {
                setPicked({ id, item: null });
                onConsult(id);
              }}
              onOpenPr={(url) => void link.run(() => client.openUrl(url))}
            />
          )}
        </div>
      )}
    </div>
  );
}

interface PrDetailProps {
  consulting: boolean;
  row: DevRow & { priority: NonNullable<ReturnType<typeof reviewPriority>>; stage: PrStage };
  /** 行の印から選んだ項目。その項目まで送る */
  focus: string | null;
  onOpenTask(id: number): void;
  onOpenPr(url: string): void;
  onConsult(id: number): void;
}

/** 既定の差し戻し通知にはレビューと同じ指摘が埋め込まれる。個別の依頼・質問はそのまま残す。 */
function isRepeatedRequest(reason: string | null) {
  return /^\d+回直しても(レビュー|確認)が通りません。(残った ❌: [\s\S]*。)?指摘を見て(進め方を決めてください|、どうするかを決めてください)$/.test(reason ?? "");
}

function PrDetail({ row, focus, onOpenTask, onOpenPr, onConsult, consulting }: PrDetailProps) {
  const gate = row.gate!;
  const pr = row.pr!;
  const cell = reviewCell(row);
  useEffect(() => {
    if (focus) document.getElementById(`check-${gate.id}-${focus}`)?.scrollIntoView?.({ block: "nearest" });
  }, [focus, gate.id]);

  const { priority } = row;
  const primaryUrl = row.stage === "beforeMerge" && pr.url;
  const manual = priority.state === "mergeable" && gate.result === MANUAL_OK;
  const ended = priority.state === "shipped" || manual;
  const unconfirmed = !ended && row.stage === "unconfirmed" && !cell?.stale;
  const actionId = priority.human ? priority.taskId : null;
  const consult = actionId === gate.id && priority.state !== "approval";
  const items = [...(cell?.items ?? [])].sort(reviewOrder);
  const findings = items.filter(i => i.status === "human" || i.status === "ng");
  const passed = items.filter(i => i.status === "ok");
  const pending = items.filter(i => i.status === "pending");
  const checked = findings.length + passed.length > 0;
  const repeated = consult && !cell?.stale && findings.some(i => i.status === "ng") && isRepeatedRequest(priority.reason);
  const summary = pr.summary !== priority.reason ? pr.summary : null;
  const renderItem = (i: StageItem) => <PrItem key={i.id} id={`check-${gate.id}-${i.id}`} item={i} focused={focus === i.id} />;
  const results = (
    <ul className="prv-items">
      {findings.map(renderItem)}
      {passed.length > 0 && (
        <li className="prv-item prv-item-ok">
          <details className="prv-passed">
            <summary>
              <strong className="prv-item-title">
                <span className="prv-item-icon prv-mark-ok" role="img" aria-label="満たす"><Check aria-hidden="true" size={14} /></span>
                条件を満たした {passed.length} 項目
              </strong>
            </summary>
            <ul className="prv-items">{passed.map(renderItem)}</ul>
          </details>
        </li>
      )}
      {pending.map(renderItem)}
    </ul>
  );

  return (
    <section className="prv-detail" aria-label={`${pr.label} のレビュー結果`}>
      <header className="prv-detail-head">
        <div className="prv-detail-title">
          <strong className="prv-detail-pr-title">{pr.title || pr.label}</strong>
          {primaryUrl && (
            <button type="button" className="btn btn-primary btn-s" onClick={() => onOpenPr(primaryUrl)}>
              PR を開く<ExternalLink aria-hidden="true" />
            </button>
          )}
          {priority.human && !(consult && consulting) && (
            <button type="button" className="btn btn-primary btn-s" data-ticket={priority.taskId !== gate.id ? priority.taskId : undefined}
              onClick={() => consult ? onConsult(gate.id) : onOpenTask(priority.taskId)}>
              {priority.state === "approval" ? "承認内容を確認" : consult ? "対応方針を相談" : "修正の相談を開く"}
            </button>
          )}
        </div>
        {priority.reason && !repeated && (priority.human ?
          <div className="prv-request"><strong>{priority.reason}</strong></div> :
          <p className="prv-summary">{priority.reason}</p>
        )}
        {ended ? <p className="prv-summary">{manual ? "人がマージ可と判定しました" : "この PR はマージまたはクローズされました"}</p> :
          cell?.stale && <p className="prv-stale">前の push の結果です。今の head は確かめ直しています。</p>}
      </header>
      {unconfirmed ? <p className="prv-empty">今回の変更に対するレビュー項目は未確認です。</p> :
        ended || cell?.stale ? (checked || summary) && (
        <details className="prv-previous">
          <summary>{ended ? "終了前のレビュー結果を見る" : "前の push の結果を見る"}</summary>
          {summary && <p className="prv-summary">{summary}</p>}
          {results}
        </details>
      ) : checked ? results : !priority.reason && (
        <p className="prv-empty">
          {summary || `レビュー結果はまだありません（${reviewLabel[priority.state]}）`}
        </p>
      )}
      {!ended && !unconfirmed && !cell?.stale && checked && (summary || repeated) && (
        <details className="prv-record">
          <summary>レビュー記録{pr.rounds > 0 && priority.state !== "fixing" ? ` · 修正 ${pr.rounds}回` : ""}</summary>
          {summary && <p className="prv-summary">{summary}</p>}
          {repeated && <p className="prv-summary">{priority.reason}</p>}
        </details>
      )}
      <footer className="prv-detail-links">
        {pr.url && !primaryUrl && (
          <button type="button" className="link-btn" onClick={() => onOpenPr(pr.url!)}>
            {pr.label}<ExternalLink aria-hidden="true" />
          </button>
        )}
        {row.task.id !== gate.id && (
          <button type="button" className="link-btn" data-ticket={row.task.id} onClick={() => onOpenTask(row.task.id)}>仕事 #{row.task.id}</button>
        )}
        {(gate.id !== actionId || consult) && (
          <button type="button" className="link-btn" onClick={() => onOpenTask(gate.id)}>レビュー #{gate.id}</button>
        )}
        {row.fix && row.fix.id !== actionId && (
          <button type="button" className="link-btn" data-ticket={row.fix.id} onClick={() => onOpenTask(row.fix!.id)}>修正 #{row.fix.id}</button>
        )}
        {!unconfirmed && !cell?.stale && pr.head && <code className="prv-sha">head {pr.head}</code>}
      </footer>
    </section>
  );
}

function PrItem({ id, item, focused }: { id: string; item: StageItem; focused: boolean }) {
  const Icon = MARK[item.status].icon;
  const c = item.check;
  const human = item.status === "human";
  const unresolved = human || item.status === "ng";
  const label = human ? "人が確認すること" : MARK[item.status].label;
  const primary = (human && c?.fix) || c?.evidence || item.title;
  const secondary = human ? c?.evidence : c?.fix;
  const title = (
    <strong className="prv-item-title">
      <span className={`prv-item-icon prv-mark-${item.status}`} role="img" aria-label={MARK[item.status].label}>
        <Icon width={14} height={14} strokeWidth={2.5} aria-hidden="true" />
      </span>
      {unresolved ? label : item.status === "pending" ? `未確認 · ${item.title}` : item.title}
    </strong>
  );
  return (
    <li id={id} className={`prv-item prv-item-${item.status}${focused ? " is-focused" : ""}`}>
      {unresolved ? (
        <>
          {title}
          <p className="prv-fix">{primary}</p>
          {secondary && secondary !== primary && (
            <p className="prv-evidence"><span>{human ? "根拠" : "修正案"}</span>{secondary}</p>
          )}
          {(c?.checked || primary !== item.title) && (
            <details className="prv-method">
              <summary>確認内容</summary>
              {primary !== item.title && <p>{item.title}</p>}
              {c?.checked && <p>{c.checked}</p>}
            </details>
          )}
        </>
      ) : item.status === "ok" ? (
        <>{title}<p className="prv-evidence">{c?.evidence}</p>{c?.checked && <p className="prv-how">{c.checked}</p>}</>
      ) : item.how ? (
        <details><summary>{title}</summary><p className="prv-how">{item.how}</p></details>
      ) : title}
    </li>
  );
}
