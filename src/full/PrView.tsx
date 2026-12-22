import { Check, CircleAlert, CircleDashed, CircleHelp, ExternalLink, GitMerge, GitPullRequestArrow, Inbox, ListChecks, ScanSearch, Wrench, X, type LucideIcon } from "lucide-react";
import { useEffect, useState, type CSSProperties } from "react";
import type { BelphClient } from "../api/client";
import type { ChecksView, Snapshot } from "../api/types";
import { buildPipeline, REVIEW_LABEL, REVIEW_TYPE, type DevRow, type ItemStatus, type ReviewState, type StageCell, type StageItem } from "./dev";
import PhaseRulesEditor from "./PhaseRulesEditor";
import "./pr.css";
import { useAction } from "./useAction";

export interface PrViewProps {
  snapshot: Snapshot;
  client: BelphClient;
  /** 受け入れ要件の結果（読み込み中は null） */
  checks: ChecksView | null;
  onOpenTask(id: number): void;
}

/** 左から流れる順のレビューの様子 */
const STAGES: { key: ReviewState; icon: LucideIcon; hint: string }[] = [
  { key: "waiting", icon: Inbox, hint: "新しい push のレビュー待ち" },
  { key: "checking", icon: ScanSearch, hint: "レビュアーがマージ可否を確認中" },
  { key: "fixing", icon: Wrench, hint: "指摘を修正中" },
  { key: "needsYou", icon: CircleAlert, hint: "人の判断が必要（修正しても通らない、修正の取り下げなど）" },
  { key: "mergeable", icon: GitPullRequestArrow, hint: "全項目を満たしている" },
  { key: "shipped", icon: GitMerge, hint: "マージまたはクローズ済み（直近7日）" },
];
const STAGE_ICON = Object.fromEntries(STAGES.map((s) => [s.key, s.icon])) as Record<ReviewState, LucideIcon>;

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

/**
 * PR ビュー: 上段にレビューの様子ごとの本数、下段の左に PR 1本＝1行（様子と項目ごとの結果）、右に選んだ PR の内訳。
 * PR の後も続く仕事の段階は出さない（開発ビューで見る）。レビューや修正を回すのはオートメーションの図で、ここからはレビューの型
 * （仕事に結べない PR を確かめる受け入れ要件）を編集できる。仕事が出した PR は、その仕事が持つレビューの段階で確かめる
 */
export default function PrView({ snapshot, client, checks, onOpenTask }: PrViewProps) {
  const library = snapshot.settings.phaseRules;
  const rows = buildPipeline(snapshot.tasks, library, checks).prs;
  const link = useAction();
  const [picked, setPicked] = useState<{ id: number; item: string | null } | null>(null);
  const [editing, setEditing] = useState(false);
  const reviewType = library.find((r) => r.phase === REVIEW_TYPE);
  const counts = (key: ReviewState) => rows.filter((r) => r.review === key).length;

  // 選んでいなければ一番上（人が動く行）を出す
  const selected = rows.find((r) => r.gate!.id === picked?.id) ?? rows[0] ?? null;

  return (
    <div className="prv">
      <ol className="prv-flow" aria-label="様子ごとの PR 数">
        {STAGES.map((s) => {
          const Icon = s.icon;
          const n = counts(s.key);
          return (
            <li key={s.key} className={`prv-stage prv-stage-${s.key}${n ? "" : " is-empty"}`} title={s.hint}>
              <span className="prv-stage-head">
                <Icon width={14} height={14} aria-hidden="true" />
                <span className="prv-stage-label">{REVIEW_LABEL[s.key]}</span>
              </span>
              <strong className="prv-stage-count num">{n}</strong>
            </li>
          );
        })}
      </ol>

      <div className="prv-toolbar">
        <button type="button" className="btn btn-s" aria-expanded={editing} onClick={() => setEditing((v) => !v)}>
          <ListChecks aria-hidden="true" />
          レビューの型（{reviewType?.acceptance.filter((a) => a.enabled).length ?? 0}）
        </button>
        <span className="prv-toolbar-note">仕事に結べない PR を確かめる受け入れ要件。仕事が出した PR は、その仕事のレビューの段階で確かめます</span>
      </div>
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
              const review = r.review!;
              const StageIcon = STAGE_ICON[review];
              const cell = reviewCell(r);
              const marks = cell?.items.filter((i) => i.status !== "pending") ?? [];
              const isSelected = gate.id === selected?.gate!.id;
              return (
                <li
                  key={gate.id}
                  className={`prv-row${isSelected ? " is-selected" : ""}`}
                  // 2段目の右に置く印の幅。PR タイトルはこの分だけ手前で省略する
                  style={marks.length ? ({ "--marks-w": `${marks.length * 21 + 8}px` } as CSSProperties) : undefined}
                >
                  <button
                    type="button"
                    className="prv-row-main"
                    aria-pressed={isSelected}
                    aria-label={`${pr.label} のレビュー結果を見る`}
                    onClick={() => setPicked({ id: gate.id, item: null })}
                  >
                    <span className="prv-row-line">
                      <span className={`prv-stage-pill prv-tone-${review}`}>
                        <StageIcon width={12} height={12} aria-hidden="true" />
                        {REVIEW_LABEL[review]}
                      </span>
                      <span className="prv-row-label mono">{pr.label}</span>
                      {pr.rounds > 0 && <span className="pill num">修正 {pr.rounds}回</span>}
                    </span>
                    {pr.title && <span className="prv-row-title">{pr.title}</span>}
                  </button>
                  {marks.length > 0 && (
                    <span className={`prv-marks${cell!.stale ? " is-stale" : ""}`} aria-label={`${pr.label} の項目ごとの結果`}>
                      {marks.map((i) => {
                        const MarkIcon = MARK[i.status].icon;
                        return (
                          <button
                            type="button"
                            key={i.id}
                            className={`prv-mark prv-mark-${i.status}`}
                            title={cell!.stale ? `前の push の結果 / ${MARK[i.status].label}: ${i.title}` : `${MARK[i.status].label}: ${i.title}`}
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

          {selected && (
            <PrDetail
              row={selected}
              focus={picked?.id === selected.gate!.id ? picked.item : null}
              onOpenTask={onOpenTask}
              onOpenPr={(url) => void link.run(() => client.openUrl(url))}
            />
          )}
        </div>
      )}
    </div>
  );
}

interface PrDetailProps {
  row: DevRow;
  /** 行の印から選んだ項目。その項目まで送る */
  focus: string | null;
  onOpenTask(id: number): void;
  onOpenPr(url: string): void;
}

/** 選んだ PR のレビュー結果: 要確認・要修正・満たす・未確認の順に、確認内容・根拠・修正内容を全部出す */
function PrDetail({ row, focus, onOpenTask, onOpenPr }: PrDetailProps) {
  const gate = row.gate!;
  const pr = row.pr!;
  const cell = reviewCell(row);
  useEffect(() => {
    if (focus) document.getElementById(`check-${gate.id}-${focus}`)?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }, [focus, gate.id]);

  const items = [...(cell?.items ?? [])].sort((a, b) => DETAIL_ORDER.indexOf(a.status) - DETAIL_ORDER.indexOf(b.status));
  const count = (s: ItemStatus) => items.filter((i) => i.status === s).length;
  const checked = items.some((i) => i.status !== "pending");

  return (
    <section className="prv-detail" aria-label={`${pr.label} のレビュー結果`}>
      <header className="prv-detail-head">
        <div className="prv-detail-title">
          <strong className="mono">{pr.label}</strong>
          <span className="prv-detail-links">
            {pr.url && (
              <button type="button" className="link-btn" onClick={() => onOpenPr(pr.url!)}>
                PR
                <ExternalLink aria-hidden="true" />
              </button>
            )}
            {row.task.id !== gate.id && (
              <button type="button" className="link-btn" onClick={() => onOpenTask(row.task.id)}>
                仕事 #{row.task.id}
              </button>
            )}
            <button type="button" className="link-btn" onClick={() => onOpenTask(gate.id)}>
              レビュー #{gate.id}
            </button>
            {row.fix && (
              <button type="button" className="link-btn" onClick={() => onOpenTask(row.fix!.id)}>
                修正 #{row.fix.id}
              </button>
            )}
          </span>
        </div>
        {pr.title && <p className="prv-detail-pr-title">{pr.title}</p>}
        {checked && (
          <p className="prv-detail-counts">
            {DETAIL_ORDER.filter(count).map((s) => (
              <span key={s} className={`prv-count num prv-count-${s}`}>
                <span className="dot" aria-hidden="true" />
                {MARK[s].label} {count(s)}
              </span>
            ))}
            {pr.head && <code className="prv-sha">head {pr.head}</code>}
          </p>
        )}
        {cell?.stale && <p className="prv-stale">前の push の結果です。今の head は確かめ直しています。</p>}
        {pr.summary && <p className="prv-summary">{pr.summary}</p>}
      </header>
      {!checked && <p className="prv-empty">レビュー結果はまだありません（{REVIEW_LABEL[row.review!]}）</p>}
      {items.length > 0 && (
        <ul className="prv-items">
          {items.map((i) => (
            <PrItem key={i.id} id={`check-${gate.id}-${i.id}`} item={i} focused={focus === i.id} />
          ))}
        </ul>
      )}
    </section>
  );
}

function PrItem({ id, item, focused }: { id: string; item: StageItem; focused: boolean }) {
  const Icon = MARK[item.status].icon;
  const c = item.check;
  return (
    <li id={id} className={`prv-item prv-item-${item.status}${focused ? " is-focused" : ""}`}>
      <strong className="prv-item-title">
        <span className={`prv-item-icon prv-mark-${item.status}`} role="img" aria-label={MARK[item.status].label}>
          <Icon width={12} height={12} strokeWidth={2.5} aria-hidden="true" />
        </span>
        {item.title}
      </strong>
      <dl>
        {c && item.status === "ng" && (
          <>
            <dt>修正内容</dt>
            <dd className="prv-fix">{c.fix}</dd>
          </>
        )}
        {c && item.status === "human" && c.fix && (
          <>
            <dt>人が確認すること</dt>
            <dd className="prv-fix">{c.fix}</dd>
          </>
        )}
        {c ? (
          <>
            <dt>結果・根拠</dt>
            <dd>{c.evidence}</dd>
            <dt>確認内容</dt>
            <dd className="prv-how">{c.checked}</dd>
          </>
        ) : (
          item.how && (
            <>
              <dt>確かめ方</dt>
              <dd className="prv-how">{item.how}</dd>
            </>
          )
        )}
      </dl>
    </li>
  );
}
