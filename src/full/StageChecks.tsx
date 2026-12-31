import { Check, ChevronRight, CircleDashed, CircleHelp, ExternalLink, GitPullRequest, Minus, ScanSearch, X, type LucideIcon } from "lucide-react";
import { formatAgo } from "./board";
import { REVIEW_LABEL, type DevRow, type ItemStatus, type StageCell, type StageItem } from "./dev";
import "./dev.css";

const ITEM: Record<ItemStatus, { icon: LucideIcon; label: string }> = {
  ok: { icon: Check, label: "満たす" },
  ng: { icon: X, label: "要修正" },
  human: { icon: CircleHelp, label: "要確認" },
  pending: { icon: CircleDashed, label: "未確認" },
};

/** 段階の印の種類。済み・要修正・要確認・進行中・これから・通らない */
export type CellTone = "ok" | "ng" | "human" | "now" | "next" | "none";

export function cellTone(c: StageCell): CellTone {
  if (c.state === "skipped") return "none";
  if (c.state === "upcoming") return "next";
  if (c.state === "passed") return "ok";
  // 前の push の結果しか無い間は、確かめ直している最中
  if (c.stale) return "now";
  return c.ng > 0 ? "ng" : c.human > 0 ? "human" : "now";
}

export const CELL_LABEL: Record<CellTone, string> = {
  ok: "済み",
  ng: "要修正あり",
  human: "要確認あり",
  now: "進行中",
  next: "これから",
  none: "通らない",
};

const CELL_ICON: Record<CellTone, LucideIcon | null> = { ok: Check, ng: X, human: CircleHelp, now: null, next: null, none: Minus };

/** 段階の印（丸）。進行中は輪、これからは点線の輪 */
export function CellMark({ tone, live = false, dim = false }: { tone: CellTone; live?: boolean; dim?: boolean }) {
  const Icon = CELL_ICON[tone];
  return (
    <span className={`ck-cell ck-cell-${tone}${live ? " is-live" : ""}${dim ? " is-dim" : ""}`} aria-hidden="true">
      {Icon && <Icon width={11} height={11} strokeWidth={3} />}
    </span>
  );
}

export function ItemMark({ status }: { status: ItemStatus }) {
  const Icon = ITEM[status].icon;
  return (
    <span className={`ck-mark ck-mark-${status}`} role="img" aria-label={ITEM[status].label}>
      <Icon width={12} height={12} strokeWidth={2.75} aria-hidden="true" />
    </span>
  );
}

export interface StageChecksProps {
  row: DevRow;
  selectedOnly?: boolean;
  /** 開発の行に表示した操作と根拠は展開後も行に残す。 */
  actionTask?: number;
  previewEvidence?: string;
  /** 開いておく段階（表の印から選んだ段階） */
  focus?: string | null;
  onOpenTask?(id: number): void;
  onOpenUrl?(url: string): void;
}

export function selectedCell(row: DevRow, focus?: string | null) {
  const shown = row.cells.filter(c => c.state !== "skipped");
  return shown.find(c => c.phase === focus) ?? shown.find(c => c.state === "active") ?? shown[shown.length - 1];
}

/** 1つの仕事の受け入れ要件を、段階ごと・項目ごとに出す。PR のチェックと同じく、満たす・要修正・要確認・未確認が一目で分かり、
 * 項目を開くと「何をどう確かめたか」と根拠が読める */
export default function StageChecks({ row, selectedOnly, actionTask, previewEvidence, focus = null, onOpenTask, onOpenUrl }: StageChecksProps) {
  const shown = row.cells.filter((c) => c.state !== "skipped");
  const active = selectedCell(row, focus);
  const unconfirmed = row.pr?.unconfirmed && (!selectedOnly || active?.verifier === "reviewer");
  const current = (selectedOnly && active ? [active] : shown).filter(c => c.state === "active" && !c.stale);
  const ng = current.reduce((n, c) => n + c.ng, 0);
  const human = current.reduce((n, c) => n + c.human, 0);
  const tone = ng > 0 ? "ng" : human > 0 ? "human" : row.total > 0 && row.ok === row.total ? "ok" : "now";
  const headline =
    ng > 0
      ? `要修正が ${ng} 項目あります`
      : human > 0
        ? `人の確認が要る項目が ${human} 項目あります`
        : row.total === 0
          ? "確かめる受け入れ要件はまだありません"
          : row.ok === row.total
            ? "ここまでの受け入れ要件をすべて満たしています"
            : `${row.total} 項目中 ${row.ok} 項目を満たしています`;
  const passed = shown.filter((c) => c.state === "passed").length;
  const here = row.cells[row.at];
  const where = row.closed
    ? "この仕事は終わりました"
    : `${here ? `今の段階: ${here.label}` : "段階が設定にありません"}（${passed}/${shown.length} 段階が済み）`;
  const other = selectedOnly && active && active !== here ? active : null;
  const bar = shown.flatMap((c) => (c.state === "upcoming" ? c.items.map((i) => ({ ...i, status: "pending" as ItemStatus })) : c.items));

  return (
    <section className="ckp" aria-label={`#${row.task.id} の受け入れ要件`}>
      <header className="ckp-head">
        <CellMark tone={unconfirmed ? "now" : other ? cellTone(other) : tone} live={!other && row.task.status === "running"} />
        <div className="ckp-headline">
          <strong>{unconfirmed ? "過去のレビューと今回の変更を照合できません" : other ? other.label + " · " + CELL_LABEL[cellTone(other)] : active?.stale ? "新しい変更を再確認中" : headline}</strong>
          {!unconfirmed && <span>{where}</span>}
        </div>
        <span className="ckp-links">
          {row.pr?.url && onOpenUrl && (
            <button type="button" className="link-btn" onClick={() => onOpenUrl(row.pr!.url!)}>
              <GitPullRequest aria-hidden="true" />
              {row.pr.label}
              <ExternalLink aria-hidden="true" />
            </button>
          )}
          {onOpenTask && row.task.id !== actionTask && (
            <button type="button" className="link-btn" onClick={() => onOpenTask(row.task.id)}>
              タスク #{row.task.id}
            </button>
          )}
          {onOpenTask && row.gate && row.gate.id !== row.task.id && row.gate.id !== actionTask && (
            <button type="button" className="link-btn" data-ticket={row.gate.id} onClick={() => onOpenTask(row.gate!.id)}>
              レビュー #{row.gate.id}
            </button>
          )}
          {onOpenTask && row.fix && row.fix.id !== actionTask && (
            <button type="button" className="link-btn" data-ticket={row.fix.id} onClick={() => onOpenTask(row.fix!.id)}>
              修正 #{row.fix.id}
            </button>
          )}
        </span>
      </header>
      {!selectedOnly && !unconfirmed && bar.length > 0 && (
        <div className="ckp-bar" role="img" aria-label={`受け入れ要件 ${row.total} 項目中 ${row.ok} 項目を満たす`}>
          {bar.map((i, n) => (
            <span key={n} className={`ckp-seg ckp-seg-${i.status}`} />
          ))}
        </div>
      )}
      <ol className="ckp-stages">
        {row.cells.map((c, i) => selectedOnly && active !== c ? null : (
          <Stage key={c.phase} cell={c} index={i} row={row} selectedOnly={selectedOnly} previewEvidence={c === here ? previewEvidence : undefined}
            open={selectedOnly || (focus ? focus === c.phase : c.state === "active")} />
        ))}
      </ol>
    </section>
  );
}

function Stage({ cell: c, index, row, open, selectedOnly, previewEvidence }: {
  selectedOnly?: boolean; cell: StageCell; index: number; row: DevRow; open: boolean; previewEvidence?: string;
}) {
  const tone = cellTone(c);
  const isReview = c.verifier === "reviewer";
  if (isReview && row.pr?.unconfirmed && c.state !== "skipped") {
    return <li className="ckp-stage is-flat" aria-label={c.label + ": 未確認"}>
      <div className="ckp-stage-head">
        <CellMark tone="now" />
        <span className="ckp-stage-step num">{index + 1}</span>
        <span className="ckp-stage-label">{c.label}</span>
        <span className="ckp-stage-note">未確認</span>
      </div>
    </li>;
  }
  const count = c.state === "skipped" ? "" : c.items.length === 0 ? "要件なし" : c.state === "upcoming" ? `${c.items.length} 項目` : `${c.ok}/${c.items.length}`;
  const head = (
    <>
      <CellMark tone={tone} live={c.state === "active" && (isReview ? row.review === "checking" || row.review === "fixing" : row.task.status === "running")} dim={c.unrecorded} />
      <span className="ckp-stage-step num">{index + 1}</span>
      <span className="ckp-stage-label">{c.label}</span>
      {isReview && row.review && c.state !== "skipped" && <span className={`pill ck-review ck-review-${row.pr?.preMerge.length ? "needsYou" : row.review}`}>
        {row.pr?.preMerge.length ? "マージ前に確認" : REVIEW_LABEL[row.review]}
      </span>}
      <span className="ckp-stage-note">
        {c.state === "skipped"
          ? "この仕事では通りません"
          : c.unrecorded
            ? "済み（項目ごとの結果は残っていません）"
            : isReview
              ? "別のレビュアーが確かめる"
              : "実行役が根拠を出す"}
      </span>
      <span className="ckp-stage-count num">{count}</span>
    </>
  );
  if (c.items.length === 0) {
    return (
      <li className={`ckp-stage is-${c.state} is-flat`} aria-label={`${c.label}: ${CELL_LABEL[tone]}`}>
        <div className="ckp-stage-head">{head}</div>
      </li>
    );
  }
  const order = { human: 0, ng: 1, pending: 2, ok: 3 };
  const ordered = selectedOnly && c.state === "active" && !c.stale
    ? [...c.items].sort((a, b) => order[a.status] - order[b.status])
    : c.items;
  const items = (
    <>
      {isReview && row.pr && (
        <p className="ckp-pr">
          <ScanSearch width={12} height={12} aria-hidden="true" />
          {row.pr.head && <code>head {row.pr.head}</code>}
          {row.pr.rounds > 0 && <span className="num">修正 {row.pr.rounds}回</span>}
          {c.stale && <span className="ckp-stale">前の push の結果です。今の head は確かめ直しています</span>}
          {row.pr.summary && <span className="ckp-pr-summary">{row.pr.summary}</span>}
        </p>
      )}
      <ul className={`ck-items${c.stale ? " is-stale" : ""}`}>
        {ordered.map((i, n) => (
          <Item key={`${i.id}-${n}`} item={c.state === "upcoming" ? { ...i, status: "pending", check: null } : i} previewEvidence={previewEvidence} />
        ))}
      </ul>
    </>
  );
  // 開発の段階ボタンと同じ操作を直下にもう一つ作らない。
  if (selectedOnly) return <li className="ckp-stage" aria-label={c.label + ": " + CELL_LABEL[tone]}>{items}</li>;
  return (
    <li className={`ckp-stage is-${c.state}`} aria-label={`${c.label}: ${CELL_LABEL[tone]}`}>
      {/* 表の印から段階を選び直した時に開き直す */}
      <details key={String(open)} open={open}>
        <summary className="ckp-stage-head">
          <ChevronRight className="ckp-chevron" width={12} height={12} aria-hidden="true" />
          {head}
        </summary>
        {items}
      </details>
    </li>
  );
}

function Item({ item, previewEvidence }: { item: StageItem; previewEvidence?: string }) {
  const c = item.check;
  return (
    <li className={`ck-item ck-item-${item.status}`}>
      <details open={item.status === "ng" || item.status === "human"}>
        <summary>
          <ItemMark status={item.status} />
          <span className="ck-item-title">{item.title}</span>
          {(!c || c.evidence !== previewEvidence) && <span className="ck-item-line">{c ? c.evidence : "まだ確かめていません"}</span>}
          {c && <span className="ck-item-at num">{formatAgo(c.at)}</span>}
          <ChevronRight className="ckp-chevron" width={12} height={12} aria-hidden="true" />
        </summary>
        <dl>
          {c && item.status === "ng" && c.fix && (
            <>
              <dt>修正内容</dt>
              <dd className="ck-fix">{c.fix}</dd>
            </>
          )}
          {c && item.status === "human" && c.fix && (
            <>
              <dt>人が確認すること</dt>
              <dd className="ck-fix">{c.fix}</dd>
            </>
          )}
          {c && c.evidence && c.evidence !== previewEvidence && (
            <>
              <dt>結果・根拠</dt>
              <dd>{c.evidence}</dd>
            </>
          )}
          {c?.checked && (
            <>
              <dt>確認内容</dt>
              <dd className="ck-how">{c.checked}</dd>
            </>
          )}
          {item.how && (
            <>
              <dt>確かめ方</dt>
              <dd className="ck-how">{item.how}</dd>
            </>
          )}
        </dl>
      </details>
    </li>
  );
}
