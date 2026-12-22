import { ChevronLeft, ChevronRight, Plus, Trash2 } from "lucide-react";
import { useRef, useState } from "react";
import type { BelphClient } from "../api/client";
import type { DevPhase, PhaseRule, Verifier } from "../api/types";
import ChecklistItems, { fromDraft, toDraft, type Draft } from "./ChecklistItems";
import { REVIEW_TYPE } from "./dev";
import "./dev.css";
import "./pr.css";
import { useAction } from "./useAction";

export interface PhaseRulesEditorProps {
  rules: PhaseRule[];
  client: BelphClient;
  onClose(): void;
  /** 仕事（チケット）が踏む段階の並びを編集する時の、そのチケット。無ければ段階の型（設定）を編集する */
  task?: { id: number; library: PhaseRule[] };
  /** 最初に開く段階。無ければ先頭 */
  initial?: DevPhase;
}


type RuleDraft = Omit<PhaseRule, "acceptance"> & { acceptance: Draft[] };

/** 新しい段階の id。この編集で一度でも使った id（消した段階のものを含む）とは重ねない。
 * 結果は段階の id に付いて残るので、消した段階の id を別の段階に使い回すと、前の段階の結果がその段階のものとして出てしまう */
const freshId = (used: Set<string>) => {
  let n = used.size + 1;
  while (used.has(`stage_${n}`)) n += 1;
  return `stage_${n}`;
};

/**
 * 段階を編集する。2つの使い方がある:
 * - 段階の型（設定）: 仕事が生まれた時に、その仕事が踏む段階を決める材料。並び順に意味は無い
 * - 仕事の段階（task を渡す）: その仕事だけが踏む並び。型から足しても、その仕事だけの段階を書いてもよい。並びがそのまま進む順になる
 */
export default function PhaseRulesEditor({ rules, client, onClose, task, initial }: PhaseRulesEditorProps) {
  const name = task ? "この仕事の段階" : "段階の型";
  const [draft, setDraft] = useState<RuleDraft[]>(() => rules.map((r) => ({ ...r, acceptance: r.acceptance.map(toDraft) })));
  const [current, setCurrent] = useState<DevPhase>(initial ?? rules[0]?.phase ?? "");
  const save = useAction();
  // この編集で使った段階の id（消したものも覚えておく）
  const used = useRef(new Set(rules.map((r) => r.phase)));
  const at = Math.max(
    0,
    draft.findIndex((r) => r.phase === current),
  );
  const rule = draft[at];
  const label = rule?.label || "この段階";
  // 段階の型のうち、レビューの型（消せない・確かめる役を変えられない）
  const locked = !task && rule?.phase === REVIEW_TYPE;
  const lockedNote = "レビューの型は消せません。仕事に結べない PR は、この型の受け入れ要件でレビューします";
  const update = (patch: Partial<RuleDraft>) => setDraft((d) => d.map((r) => (r.phase === rule.phase ? { ...r, ...patch } : r)));
  /** 今見ている段階の後ろに足す。template があれば型を写す（id が重なれば振り直す） */
  const add = (template?: PhaseRule) => {
    for (const r of draft) used.current.add(r.phase);
    const phase = template && !used.current.has(template.phase) ? template.phase : freshId(used.current);
    used.current.add(phase);
    const next: RuleDraft = template
      ? { ...template, phase, acceptance: template.acceptance.map(toDraft) }
      : { phase, label: "新しい段階", verifier: "worker", workflow: "", cautions: "", acceptance: [] };
    setDraft((d) => (d.length === 0 ? [next] : [...d.slice(0, at + 1), next, ...d.slice(at + 1)]));
    setCurrent(phase);
  };
  const remove = () => {
    setDraft((d) => d.filter((r) => r.phase !== rule.phase));
    setCurrent(draft[at + 1]?.phase ?? draft[at - 1]?.phase ?? "");
  };
  const move = (dir: -1 | 1) =>
    setDraft((d) => {
      const next = [...d];
      [next[at], next[at + dir]] = [next[at + dir], next[at]];
      return next;
    });

  const onSave = async () => {
    const phaseRules: PhaseRule[] = draft.map((r) => ({ ...r, acceptance: r.acceptance.map(fromDraft) }));
    if (await save.run(() => (task ? client.setTaskPlan(task.id, phaseRules) : client.updateSettings({ phaseRules })))) onClose();
  };

  return (
    <section className="prc" aria-label={name}>
      <header className="prc-head">
        <div>
          <h2>{name}</h2>
          <p className="prc-note">
            {task
              ? "この仕事は、ここに並べた段階を左から順に進みます。段階を終える時に受け入れ要件を項目ごとに確かめ、全て満たすまで次の段階へは進みません。型から足すことも、この仕事だけの段階を書くこともできます。並びを空にすると、段階を踏まない仕事になります。"
              : "仕事が生まれた時に、その仕事がどの段階を踏むかを仕事ごとに決めます。ここは、その時に使える段階の型（作業フロー・注意点・受け入れ要件）の置き場です。型を変えても、すでに段階の決まった仕事は変わりません。確かめるのは、作業した実行役（根拠を出す）か、別の会話のレビュアー（PR を確かめる）です。"}
          </p>
        </div>
        <div className="prc-actions">
          <button type="button" className="btn btn-ghost btn-s" onClick={onClose}>
            閉じる
          </button>
          <button type="button" className="btn btn-primary btn-s" onClick={() => void onSave()} disabled={save.pending}>
            保存
          </button>
        </div>
      </header>
      {save.error && (
        <p className="inline-error" role="alert">
          {save.error}
        </p>
      )}
      <div className="phr-tabs" role="tablist" aria-label={task ? "段階の並び" : "段階の型"}>
        {draft.map((r, i) => {
          const enabled = r.acceptance.filter((a) => a.enabled).length;
          return (
            <button
              key={r.phase}
              type="button"
              role="tab"
              id={`phr-tab-${r.phase}`}
              aria-selected={r.phase === rule?.phase}
              aria-controls="phr-panel"
              className="phr-tab"
              onClick={() => setCurrent(r.phase)}
            >
              {task && <span className="num">{i + 1}</span>}
              {r.label || r.phase}
              <span className="phr-tab-count num" aria-label={`受け入れ要件 ${enabled}件`}>
                {enabled}
              </span>
            </button>
          );
        })}
        <button type="button" className="phr-tab phr-tab-add" onClick={() => add()}>
          <Plus width={12} height={12} aria-hidden="true" />
          {task ? "段階を書いて足す" : "型を足す"}
        </button>
        {task && task.library.length > 0 && (
          <select
            className="prc-input phr-from-library"
            aria-label="型から段階を足す"
            value=""
            onChange={(e) => {
              const t = task.library.find((r) => r.phase === e.target.value);
              if (t) add(t);
            }}
          >
            <option value="">型から足す…</option>
            {task.library.map((r) => (
              <option key={r.phase} value={r.phase}>
                {r.label}
              </option>
            ))}
          </select>
        )}
      </div>
      {!rule && <p className="prc-note">{task ? "段階がありません（段階を踏まない仕事）。型から足すか、段階を書いて足してください。" : "型がありません。「型を足す」で作ってください。"}</p>}
      {rule && (
      <div id="phr-panel" role="tabpanel" aria-labelledby={`phr-tab-${rule.phase}`} className="phr-panel">
        <div className="phr-stage-bar">
          <label className="phr-field">
            <span>段階の名前</span>
            <input className="prc-input" aria-label="段階の名前" value={rule.label} onChange={(e) => update({ label: e.target.value })} />
          </label>
          <label className="phr-field phr-verifier">
            <span>受け入れ要件を確かめる役</span>
            <select
              className="prc-input"
              aria-label="受け入れ要件を確かめる役"
              value={rule.verifier}
              disabled={locked}
              title={locked ? lockedNote : undefined}
              onChange={(e) => update({ verifier: e.target.value as Verifier })}
            >
              <option value="worker">作業した実行役（項目ごとに根拠を出す）</option>
              <option value="reviewer">別の会話のレビュアー（出ている PR を確かめる。1つの仕事に1つまで）</option>
            </select>
          </label>
          <span className="phr-stage-ops">
            {task && (
              <>
                <button type="button" className="icon-btn" aria-label={`${label}を前へ`} disabled={at === 0} onClick={() => move(-1)}>
                  <ChevronLeft aria-hidden="true" />
                </button>
                <button type="button" className="icon-btn" aria-label={`${label}を後ろへ`} disabled={at === draft.length - 1} onClick={() => move(1)}>
                  <ChevronRight aria-hidden="true" />
                </button>
              </>
            )}
            <button type="button" className="icon-btn" aria-label={`${label}を消す`} disabled={locked} title={locked ? lockedNote : undefined} onClick={remove}>
              <Trash2 aria-hidden="true" />
            </button>
          </span>
        </div>
        {locked && <p className="prc-note">{lockedNote}。名前・作業フロー・注意点・受け入れ要件は変えられます。</p>}
        <label className="phr-field">
          <span>作業フローの基本</span>
          <textarea
            className="prc-input"
            aria-label={`${label}の作業フローの基本`}
            placeholder="この段階で何をどの順に進めるか"
            rows={3}
            value={rule.workflow}
            onChange={(e) => update({ workflow: e.target.value })}
          />
        </label>
        <label className="phr-field">
          <span>注意点</span>
          <textarea
            className="prc-input"
            aria-label={`${label}の注意点`}
            placeholder="この段階で外しやすいこと・やってはいけないこと"
            rows={3}
            value={rule.cautions}
            onChange={(e) => update({ cautions: e.target.value })}
          />
        </label>
        <h3 className="phr-sub">受け入れ要件</h3>
        {rule.acceptance.length === 0 && <p className="prc-note">なし（この段階は確かめずに次へ進みます）</p>}
        <ChecklistItems
          key={rule.phase}
          draft={rule.acceptance}
          onChange={(acceptance) => update({ acceptance })}
          titlePlaceholder="この段階を終えたと言える条件"
          howPlaceholder={rule.verifier === "reviewer" ? "確かめ方と、根拠として書くもの（レビュアーへの指示になります）" : "確かめ方と、根拠として書くもの（実行役への指示になります）"}
        />
      </div>
      )}
    </section>
  );
}
