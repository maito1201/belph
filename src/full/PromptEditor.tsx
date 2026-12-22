import { useState } from "react";
import type { BelphClient } from "../api/client";
import type { AutoPrompts } from "../api/types";
import { useAction } from "./useAction";

export type PromptKey = keyof AutoPrompts;

export const PROMPTS: Record<PromptKey, { label: string; note: string }> = {
  autonomy: {
    label: "実行役の自走方針",
    note: "バックグラウンド・Claude Desktop の実行役に共通で渡す方針（承認を求めずに進める範囲と、人に回す基準）。次に着手するタスクと、Desktop に続きを促す時から反映されます。",
  },
};

const ALL = Object.keys(PROMPTS) as PromptKey[];

export interface PromptEditorProps {
  /** この編集欄で扱うプロンプト（2つ以上ならタブで切り替える） */
  keys: PromptKey[];
  saved: AutoPrompts;
  defaults: AutoPrompts;
  client: BelphClient;
}

/** 空の項目を既定で埋める（画面には実際に使われる文を出す） */
const effective = (saved: AutoPrompts, defaults: AutoPrompts): AutoPrompts =>
  Object.fromEntries(ALL.map((k) => [k, saved[k].trim() ? saved[k] : defaults[k]])) as unknown as AutoPrompts;

/** 自走時のプロンプトを編集する。既定と同じ項目は空で保存し、既定の改善がそのまま届くようにする */
export default function PromptEditor({ keys, saved, defaults, client }: PromptEditorProps) {
  const [draft, setDraft] = useState<AutoPrompts>(() => effective(saved, defaults));
  const [base, setBase] = useState<AutoPrompts>(draft);
  const [current, setCurrent] = useState<PromptKey>(keys[0]);
  const save = useAction();
  const meta = PROMPTS[current];
  const dirty = keys.some((k) => draft[k] !== base[k]);

  const onSave = async () => {
    // ここで扱わない項目は保存済みのまま送る
    const autoPrompts = Object.fromEntries(
      ALL.map((k) => [k, !keys.includes(k) ? saved[k] : draft[k].trim() === defaults[k].trim() ? "" : draft[k]]),
    ) as unknown as AutoPrompts;
    if (await save.run(() => client.updateSettings({ autoPrompts }))) {
      const next = effective(autoPrompts, defaults);
      setDraft(next);
      setBase(next);
    }
  };

  const box = (
    <textarea
      className="prc-input settings-prompt"
      aria-label={`${meta.label}のプロンプト`}
      rows={12}
      value={draft[current]}
      onChange={(e) => setDraft((d) => ({ ...d, [current]: e.target.value }))}
    />
  );

  return (
    <div className="prompt-editor">
      <p className="settings-note">空にして保存すると既定に戻ります。変更は次に AI を起こす時から反映されます。</p>
      {keys.length > 1 ? (
        <>
          <div className="phr-tabs" role="tablist" aria-label="プロンプト">
            {keys.map((k) => (
              <button
                key={k}
                type="button"
                role="tab"
                id={`prompt-tab-${k}`}
                aria-selected={k === current}
                aria-controls="prompt-panel"
                className="phr-tab"
                onClick={() => setCurrent(k)}
              >
                {PROMPTS[k].label}
                {draft[k].trim() !== defaults[k].trim() && (
                  <span className="settings-edited" aria-label="編集済み">
                    ●
                  </span>
                )}
              </button>
            ))}
          </div>
          <div id="prompt-panel" role="tabpanel" aria-labelledby={`prompt-tab-${current}`} className="phr-panel">
            <p className="settings-note">{meta.note}</p>
            {box}
          </div>
        </>
      ) : (
        <>
          <p className="settings-note">{meta.note}</p>
          {box}
        </>
      )}
      {save.error && (
        <p className="inline-error" role="alert">
          保存に失敗しました: {save.error}
        </p>
      )}
      <div className="settings-actions">
        <button
          type="button"
          className="btn btn-ghost btn-s"
          disabled={draft[current] === defaults[current]}
          onClick={() => setDraft((d) => ({ ...d, [current]: defaults[current] }))}
        >
          既定に戻す
        </button>
        <span className="settings-status" role="status">
          {dirty ? "未保存の変更があります" : ""}
        </span>
        <button
          type="button"
          className="btn btn-primary btn-s"
          aria-label="プロンプトを保存"
          onClick={() => void onSave()}
          disabled={!dirty || save.pending}
        >
          保存
        </button>
      </div>
    </div>
  );
}
