import { X } from "lucide-react";
import { useEffect, useState } from "react";
import type { BelphClient } from "../api/client";
import type { AutoPrompts, Settings } from "../api/types";
import PromptEditor from "./PromptEditor";
import { useAction } from "./useAction";

export interface SettingsDialogProps {
  settings: Settings;
  defaults: AutoPrompts;
  client: BelphClient;
  onClose(): void;
}

type SwitchKey = keyof Pick<Settings, "pstack" | "desktopSessions">;

const SWITCHES: { key: SwitchKey; label: string; note: string }[] = [
  {
    key: "pstack",
    label: "pstack を使う",
    note: "オン: 実行担当が pstack の poteto-mode で進めます（トークン消費が増えます）。オフ: 通常の手順で進めます。",
  },
  {
    key: "desktopSessions",
    label: "Claude Desktop で進める",
    note: "オン: Desktop 担当のタスクと PR の修正を Claude Desktop の会話で進めます（Desktop で見守れます）。オフ: すべてバックグラウンドで進めます。",
  },
];

/** Windows では Belph から Claude Desktop の会話に指示を送れないので、その設定を出さない */
export function availableSwitches(userAgent: string) {
  return /Windows/.test(userAgent) ? SWITCHES.filter((s) => s.key !== "desktopSessions") : SWITCHES;
}

/** pstack・Claude Desktop の使い方、業務の説明（収集役の指示書）、実行役の自走方針を変える。
 * 収集役・推進役のプロンプトはオートメーションのノードで変える */
export default function SettingsDialog({ settings, defaults, client, onClose }: SettingsDialogProps) {
  const [profile, setProfile] = useState(settings.workProfile);
  const [savedProfile, setSavedProfile] = useState(settings.workProfile);
  const toggle = useAction();
  const saveProfile = useAction();

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const onSaveProfile = async () => {
    if (await saveProfile.run(() => client.updateSettings({ workProfile: profile }))) setSavedProfile(profile);
  };

  return (
    <>
      <div className="settings-scrim" onClick={onClose} aria-hidden="true" />
      <section className="settings" role="dialog" aria-modal="true" aria-label="設定">
        <header className="settings-head">
          <h2>設定</h2>
          <button type="button" className="icon-btn" onClick={onClose} aria-label="設定を閉じる">
            <X aria-hidden="true" />
          </button>
        </header>
        <div className="settings-body">
          <section className="settings-section" aria-label="実行のしかた">
            <h3>実行のしかた</h3>
            {toggle.error && (
              <p className="inline-error" role="alert">
                設定の変更に失敗しました: {toggle.error}
              </p>
            )}
            {availableSwitches(navigator.userAgent).map((s) => {
              const on = settings[s.key];
              return (
                <div key={s.key} className="settings-switch">
                  <button
                    type="button"
                    role="switch"
                    aria-checked={on}
                    aria-label={s.label}
                    className="switch"
                    disabled={toggle.pending}
                    onClick={() => void toggle.run(() => client.updateSettings({ [s.key]: !on }))}
                  >
                    <span className="switch-track" aria-hidden="true">
                      <span className="switch-knob" />
                    </span>
                    {s.label}
                  </button>
                  <p className="settings-note">{s.note}</p>
                </div>
              );
            })}
          </section>
          <section className="settings-section" aria-label="業務の説明">
            <h3>業務の説明（work_profile）</h3>
            <p className="settings-note">
              収集役はこれだけを読んで、どこを見て何を拾うかを決めます（タスクの出どころ・ルーチン・任せてよいこと・作業ディレクトリ）。空にすると収集しません。初回インタビューで秘書が書き、秘書に頼んでも直せます。
            </p>
            <textarea
              className="prc-input settings-prompt"
              aria-label="業務の説明"
              rows={12}
              placeholder={"## 役割\n## タスクの出どころ\n## ルーチン\n## 任せてよいこと・任せないこと\n## 作業ディレクトリ"}
              value={profile}
              onChange={(e) => setProfile(e.target.value)}
            />
            {saveProfile.error && (
              <p className="inline-error" role="alert">
                保存に失敗しました: {saveProfile.error}
              </p>
            )}
            <div className="settings-actions">
              <span className="settings-status" role="status">
                {profile !== savedProfile ? "未保存の変更があります" : ""}
              </span>
              <button
                type="button"
                className="btn btn-primary btn-s"
                aria-label="業務の説明を保存"
                onClick={() => void onSaveProfile()}
                disabled={profile === savedProfile || saveProfile.pending}
              >
                保存
              </button>
            </div>
          </section>
          <section className="settings-section" aria-label="実行役の自走方針">
            <h3>実行役の自走方針</h3>
            <PromptEditor keys={["autonomy"]} saved={settings.autoPrompts} defaults={defaults} client={client} />
          </section>
        </div>
      </section>
    </>
  );
}
