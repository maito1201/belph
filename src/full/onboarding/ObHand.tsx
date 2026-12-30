import { useState } from "react";
import type { BelphClient } from "../../api/client";
import type { PersonalizeShow, Snapshot } from "../../api/types";
import AutomationView from "../AutomationView";
import PhaseRulesEditor from "../PhaseRulesEditor";
import PromptEditor from "../PromptEditor";
import { useAction } from "../useAction";
import "../dev.css";
import "./ob-hand.css";

export interface ObHandProps {
  show: PersonalizeShow;
  snapshot: Snapshot;
  client: BelphClient;
  /** 別の設定の画面へ移る。null で、この画面を閉じる */
  onOpen(show: PersonalizeShow | null): void;
}

/** 業務の説明を書いて保存する */
function ProfileEditor({ saved, client }: { saved: string; client: BelphClient }) {
  const [draft, setDraft] = useState(saved);
  const [base, setBase] = useState(saved);
  const save = useAction();
  const onSave = async () => {
    if (await save.run(() => client.updateSettings({ workProfile: draft }))) setBase(draft);
  };
  return (
    <>
      <p className="settings-note">
        収集役はこれだけを読んで、どこを見て何を拾うかを決めます（タスクの出どころ・ルーチン・任せてよいこと・作業ディレクトリ）。空にすると収集しません。
      </p>
      <textarea
        className="prc-input settings-prompt"
        aria-label="業務の説明"
        rows={12}
        placeholder={"## 役割\n## タスクの出どころ\n## ルーチン\n## 任せてよいこと・任せないこと\n## 作業ディレクトリ"}
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
      />
      {save.error && (
        <p className="inline-error" role="alert">
          保存に失敗しました: {save.error}
        </p>
      )}
      <div className="settings-actions">
        <span className="settings-status" role="status">
          {draft !== base ? "未保存の変更があります" : ""}
        </span>
        <button type="button" className="btn btn-primary btn-s" aria-label="業務の説明を保存" onClick={() => void onSave()} disabled={draft === base || save.pending}>
          保存
        </button>
      </div>
    </>
  );
}

/** 変更の対話で開く、手で直せる設定の画面。ふだんの画面と同じ編集の部品を、そのままステージに置く。
 *  下の帯の対話は続いているので、ここで直しても、アシスタントに頼んでもよい */
export default function ObHand({ show, snapshot, client, onOpen }: ObHandProps) {
  const { settings } = snapshot;
  switch (show.part) {
    case "profile":
      return (
        <div className="ob-hand ob-hand-doc">
          <section className="settings-section" aria-label="業務の説明（work_profile）">
            <h3>業務の説明（work_profile）</h3>
            {/* アシスタントが書き換えたら、書きかけを捨てて、保存された文から始める */}
            <ProfileEditor key={settings.workProfile} saved={settings.workProfile} client={client} />
          </section>
        </div>
      );
    case "autonomy":
      return (
        <div className="ob-hand ob-hand-doc">
          <section className="settings-section" aria-label="実行役の自走方針">
            <h3>実行役の自走方針</h3>
            <PromptEditor key={settings.autoPrompts.autonomy} keys={["autonomy"]} saved={settings.autoPrompts} defaults={snapshot.defaultAutoPrompts} client={client} />
          </section>
        </div>
      );
    case "automation":
      return (
        <div className="ob-hand ob-hand-flow">
          <AutomationView editingOnly key={show.node ?? ""} snapshot={snapshot} client={client} checks={null} focus={show.node} onOpenDev={() => onOpen({ part: "stages" })} />
        </div>
      );
    case "stages":
      return (
        <div className="ob-hand ob-hand-stages">
          <PhaseRulesEditor key={`${show.phase ?? ""}:${JSON.stringify(settings.phaseRules)}`} rules={settings.phaseRules} client={client} initial={show.phase} onClose={() => onOpen(null)} />
        </div>
      );
  }
}
