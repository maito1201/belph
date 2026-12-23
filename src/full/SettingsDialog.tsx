import { X } from "lucide-react";
import { useEffect } from "react";
import type { BelphClient } from "../api/client";
import type { Settings } from "../api/types";
import { useAction } from "./useAction";

export interface SettingsDialogProps {
  settings: Settings;
  client: BelphClient;
  onClose(): void;
  /** パーソナライズ設定の対話を始める */
  onPersonalize(): void;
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

/** pstack・Claude Desktop の使い方を変える。業務の説明・自走方針・オートメーション・段階の型は、
 * ここから入るパーソナライズ設定の対話で、アシスタントに頼んで変える */
export default function SettingsDialog({ settings, client, onClose, onPersonalize }: SettingsDialogProps) {
  const toggle = useAction();

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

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
          <section className="settings-section" aria-label="パーソナライズ設定">
            <h3>オートメーション</h3>
            <p className="settings-note">Belphのオートメーションの振る舞いをエージェントと対話しながら変更します。</p>
            <div>
              <button type="button" className="btn btn-primary btn-s" onClick={onPersonalize}>
                パーソナライズ設定
              </button>
            </div>
          </section>
        </div>
      </section>
    </>
  );
}
