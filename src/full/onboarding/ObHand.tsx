import { ArrowLeft } from "lucide-react";
import { useState } from "react";
import type { BelphClient } from "../../api/client";
import type { PersonalizeShow, Snapshot } from "../../api/types";
import AutomationView from "../AutomationView";
import PhaseRulesEditor from "../PhaseRulesEditor";
import PromptEditor from "../PromptEditor";
import { useAction } from "../useAction";
import type { Onboarding } from "./useOnboarding";
import "../dev.css";
import "./ob-hand.css";

export interface ObHandProps {
  show: PersonalizeShow;
  snapshot: Snapshot;
  client: BelphClient;
  /** 別の設定の画面へ移る。null で、この画面を閉じる */
  onOpen(show: PersonalizeShow | null): void;
}

/** 編集中は対話に戻る操作と、ほかの項目への移動だけに絞る。 */
export function HandNavigation({ ob }: { ob: Onboarding }) {
  const setup = ob.mode === "setup";
  return (
    <nav className="ob-hand-nav" aria-label="章">
      <button type="button" className="ob-hand-back" onClick={setup ? ob.closeHand : () => ob.jump(0)}>
        <ArrowLeft size={14} aria-hidden="true" />
        {setup ? "説明に戻る" : "項目一覧に戻る"}
      </button>
      {!setup && ob.chapters.slice(1).map((chapter, i) => chapter.here ? (
        <span key={chapter.name} aria-current="page">{chapter.name}</span>
      ) : (
        <button key={chapter.name} type="button" onClick={() => ob.jump(i + 1)}>{chapter.name}</button>
      ))}
    </nav>
  );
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
      <p className="ob-hand-scope" id="ob-profile-scope">
        次回の収集と実行から使います。空欄で保存すると、仕事の収集を停止します。
      </p>
      <textarea
        className="prc-input settings-prompt"
        aria-label="業務の説明"
        aria-describedby="ob-profile-scope"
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

/** 変更の対話で開く編集画面。保存と既定値の扱いは各設定の編集部品に任せる。 */
export default function ObHand({ show, snapshot, client, onOpen }: ObHandProps) {
  const { settings } = snapshot;
  switch (show.part) {
    case "profile":
      return (
        <div className="ob-hand ob-hand-doc ob-hand-profile">
          <section className="settings-section" aria-label="業務の説明">
            <h3>担当する仕事と、仕事を探す場所</h3>
            {/* アシスタントが書き換えたら、書きかけを捨てて、保存された文から始める */}
            <ProfileEditor key={settings.workProfile} saved={settings.workProfile} client={client} />
          </section>
        </div>
      );
    case "autonomy":
      return (
        <div className="ob-hand ob-hand-doc ob-hand-policy">
          <section className="settings-section" aria-label="実行役の自走方針">
            <h3>実行役に任せる作業と、事前に確認してほしいこと</h3>
            <p className="ob-hand-scope">ここでの指示は、操作の承認設定を変更しません。</p>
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
