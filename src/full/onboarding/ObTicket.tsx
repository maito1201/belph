import { ScanSearch } from "lucide-react";
import type { PhaseRule } from "../../api/types";
import { StatusIcon } from "../../components/icons";
import { CellMark } from "../StageChecks";
import "../dev.css";
import "./onboarding.css";

/** 段階の型が無い・項目が無い時に、行に出す項目数 */
const IMPL_ITEMS = 2;
const REVIEW_ITEMS = 6;

const itemsOf = (rules: PhaseRule[], phase: string, fallback: number) =>
  rules.find((r) => r.phase === phase)?.acceptance.filter((a) => a.enabled).length || fallback;

export interface ObTicketProps {
  /** 実装とレビューの項目数を数える、段階の型 */
  rules: PhaseRule[];
  /** 行の進み。0 = 実装 0/N、1 = 実装 1/N、2 = 実装が済み、3 = レビューが今 */
  n: number;
  /** 行の一言。null なら n から決まる文 */
  line: string | null;
  hidden?: boolean;
  /** 行の部品（data-k の名前）を薄く出す時に付けるクラス */
  dim(k: string): string;
}

/** 仕事1件の例を、開発ビューの行（1行が1チケット、マスが段階）の見た目で出す。見るだけで、押せない */
export default function ObTicket({ rules, n, line, hidden, dim }: ObTicketProps) {
  const impl = itemsOf(rules, "implementation", IMPL_ITEMS);
  const review = itemsOf(rules, "review", REVIEW_ITEMS);
  const text =
    line ??
    [
      "実装の受け入れ要件を、まだ満たしていない",
      `実装の受け入れ要件を、${impl}つのうち1つ満たした`,
      "実装の受け入れ要件を、全部満たした",
      "全部満たしたので、レビューへ進んだ",
    ][n];
  const implState = n >= 2 ? "済み" : "進行中";
  const implCount = n >= 2 ? impl : n;

  return (
    // 場面が替わっても出ている間は、前の場面の位置から動いて見えるように、同じ名前を付ける
    <div className={`dev ob-ticket${hidden ? " ob-hide" : ""}`} aria-hidden={hidden} data-carry={hidden ? undefined : "ticket"}>
      <div className="dev-table">
        <ul className="dev-rows" aria-label="進行中の仕事">
          <li className="dev-row dev-row-running">
            <div className="dev-row-grid">
              <div className="dev-row-main">
                <span className={`dev-row-top${dim("tmain")}`} data-k="tmain">
                  <StatusIcon status="running" size={14} />
                  <span className="dev-row-id num">#12</span>
                </span>
                <span className={`dev-row-title${dim("tmain")}`} data-k="tmain">
                  注文キャンセルの返金
                </span>
                {/* 文が変わったら作り直して、薄く現れ直す */}
                <span key={text} className={`dev-row-line ob-swap${dim("tline")}`} data-k="tline">
                  {text}
                </span>
              </div>
              <ol className="dev-steps" aria-label="#12 が踏む段階">
                <li key={`impl${n >= 3 ? 2 : n}`} className={`ob-swap${dim("tc0")}`} data-k="tc0" aria-label={`#12 実装: ${implState}（${implCount}/${impl}）`}>
                  <div className={`dev-cell dev-cell-${n >= 2 ? "ok" : "now"} is-reached is-first`}>
                    <CellMark tone={n >= 2 ? "ok" : "now"} live={n < 2} />
                    <span className="dev-cell-label">実装</span>
                    <span className="dev-cell-text num">
                      {implCount}/{impl}
                    </span>
                  </div>
                </li>
                <li key={`review${n >= 3}`} className={`ob-swap${dim("tc1")}`} data-k="tc1" aria-label={n >= 3 ? `#12 レビュー: 進行中（0/${review}）` : "#12 レビュー: これから"}>
                  <div className={`dev-cell dev-cell-${n >= 3 ? "now" : "next"}${n >= 2 ? " is-reached" : ""}`}>
                    <CellMark tone={n >= 3 ? "now" : "next"} live={n >= 3} />
                    <span className="dev-cell-label">
                      レビュー
                      <ScanSearch width={10} height={10} aria-hidden="true" />
                    </span>
                    <span className="dev-cell-text num">{n >= 3 ? `0/${review}` : `${review} 項目`}</span>
                  </div>
                </li>
              </ol>
            </div>
          </li>
        </ul>
      </div>
    </div>
  );
}
