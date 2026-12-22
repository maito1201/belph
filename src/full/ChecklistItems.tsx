import { ChevronDown, ChevronUp, Plus, Trash2 } from "lucide-react";
import type { ChecklistItem } from "../api/types";
import "./pr.css";

/** 編集中の項目。対象リポジトリは入力どおりの文字で持ち、保存する時に分ける（打っている途中の「,」を消さない） */
export type Draft = Omit<ChecklistItem, "repos"> & { repos: string };

export const toDraft = (it: ChecklistItem): Draft => ({
  ...it,
  repos: it.repos.join(", "),
});
export const fromDraft = (d: Draft): ChecklistItem => ({
  ...d,
  repos: d.repos
    .split(",")
    .map((r) => r.trim())
    .filter(Boolean),
});
/** 新しい項目。ID は今ある項目と重ならない最小の番号にする（消してから足しても重複で保存に失敗しない） */
const blank = (existing: Draft[]): Draft => {
  const ids = new Set(existing.map((d) => d.id));
  let n = existing.length + 1;
  while (ids.has(`item_${n}`)) n += 1;
  return { id: `item_${n}`, title: "", how: "", repos: "", enabled: true };
};

export interface ChecklistItemsProps {
  draft: Draft[];
  onChange(next: Draft[]): void;
  /** 項目名の入力欄の案内 */
  titlePlaceholder?: string;
  /** 確かめ方の入力欄の案内 */
  howPlaceholder?: string;
}

/** チェックリストの項目（レビュー項目・工程の受け入れ要件）を並べて編集する。保存は呼び出し側 */
export default function ChecklistItems({
  draft,
  onChange,
  titlePlaceholder = "何を担保するか",
  howPlaceholder = "確認方法と、根拠として書くもの（レビュアーへの指示になります）",
}: ChecklistItemsProps) {
  const setDraft = (f: (d: Draft[]) => Draft[]) => onChange(f(draft));
  const update = (i: number, patch: Partial<Draft>) => setDraft((d) => d.map((it, j) => (j === i ? { ...it, ...patch } : it)));
  const move = (i: number, by: number) =>
    setDraft((d) => {
      const next = [...d];
      const [it] = next.splice(i, 1);
      next.splice(i + by, 0, it);
      return next;
    });

  return (
    <>
      <ol className="prc-items">
        {draft.map((it, i) => (
          <li key={i} className={`prc-item${it.enabled ? "" : " is-off"}`}>
            <div className="prc-row">
              <span className="prc-index num">{i + 1}</span>
              <input
                className="prc-input prc-title"
                aria-label={`項目${i + 1}の名前`}
                placeholder={titlePlaceholder}
                value={it.title}
                onChange={(e) => update(i, { title: e.target.value })}
              />
              <label className="prc-enabled">
                <input type="checkbox" checked={it.enabled} onChange={(e) => update(i, { enabled: e.target.checked })} />
                有効
              </label>
              <span className="prc-order">
                <button
                  type="button"
                  className="icon-btn"
                  aria-label={`項目${i + 1}を上へ`}
                  disabled={i === 0}
                  onClick={() => move(i, -1)}
                >
                  <ChevronUp aria-hidden="true" />
                </button>
                <button
                  type="button"
                  className="icon-btn"
                  aria-label={`項目${i + 1}を下へ`}
                  disabled={i === draft.length - 1}
                  onClick={() => move(i, 1)}
                >
                  <ChevronDown aria-hidden="true" />
                </button>
                <button
                  type="button"
                  className="icon-btn"
                  aria-label={`項目${i + 1}を消す`}
                  onClick={() => setDraft((d) => d.filter((_, j) => j !== i))}
                >
                  <Trash2 aria-hidden="true" />
                </button>
              </span>
            </div>
            <textarea
              className="prc-input prc-how"
              aria-label={`項目${i + 1}の確かめ方`}
              placeholder={howPlaceholder}
              rows={3}
              value={it.how}
              onChange={(e) => update(i, { how: e.target.value })}
            />
            <div className="prc-meta">
              <label>
                <span>ID</span>
                <input
                  className="prc-input mono"
                  aria-label={`項目${i + 1}の ID`}
                  value={it.id}
                  onChange={(e) => update(i, { id: e.target.value })}
                />
              </label>
              <label className="prc-repos">
                <span>対象リポジトリ</span>
                <input
                  className="prc-input"
                  aria-label={`項目${i + 1}の対象リポジトリ`}
                  placeholder="空欄で全リポジトリ（例: api, owner/web）"
                  value={it.repos}
                  onChange={(e) => update(i, { repos: e.target.value })}
                />
              </label>
            </div>
          </li>
        ))}
      </ol>
      <button
        type="button"
        className="btn btn-s prc-add"
        aria-label="項目を追加"
        onClick={() => setDraft((d) => [...d, blank(d)])}
      >
        <Plus aria-hidden="true" />
        項目を追加
      </button>
    </>
  );
}
