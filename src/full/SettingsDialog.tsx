import { X } from "lucide-react";
import { useEffect, useState } from "react";
import type { BelphClient } from "../api/client";
import { AGENT_PROVIDER_LABELS, type AgentModel, type AgentProvider, type Settings } from "../api/types";
import { useAction } from "./useAction";

export interface SettingsDialogProps {
  settings: Settings;
  client: BelphClient;
  onClose(): void;
  /** パーソナライズ設定の対話を始める */
  onPersonalize?: () => void;
}

type SwitchKey = keyof Pick<Settings, "pstack" | "desktopSessions">;

const MODEL_SETTING = {
  claude_code: "claudeCodeModel",
  codex: "codexModel",
  open_code: "openCodeModel",
} as const;

function AgentModelCheck({ client, provider, disabled }: { client: BelphClient; provider: AgentProvider; disabled: boolean }) {
  const action = useAction();
  const [confirmed, setConfirmed] = useState<string | null>(null);
  return (
    <>
      <button
        type="button"
        className="btn btn-s"
        disabled={disabled || action.pending}
        onClick={() => {
          setConfirmed(null);
          void action.run(async () => setConfirmed(await client.checkAgentModel(provider)));
        }}
      >
        {action.pending ? "応答を確認しています…" : "応答を確認"}
      </button>
      {action.error && <p className="inline-error" role="alert">{action.error}</p>}
      {confirmed !== null && <p className="settings-note" role="status">{confirmed || AGENT_PROVIDER_LABELS[provider]} の応答を確認しました。</p>}
    </>
  );
}

function AgentModelPicker({ client, provider, selected, saving, onSelect }: {
  client: BelphClient;
  provider: AgentProvider;
  selected: string | null;
  saving: boolean;
  onSelect(model: string): void;
}) {
  const [models, setModels] = useState<AgentModel[] | null>(null);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [search, setSearch] = useState("");
  useEffect(() => {
    let active = true;
    client.getAgentModels(provider).then(
      (list) => { if (active) setModels(list); },
      (reason: unknown) => { if (active) setError(String(reason)); },
    );
    return () => { active = false; };
  }, [client, provider, attempt]);
  const query = search.trim().toLowerCase();
  const visible = models?.filter((model) => model.id === selected || `${model.label} ${model.id}`.toLowerCase().includes(query)) ?? [];
  const selectedMissing = selected && !models?.some((model) => model.id === selected);
  return (
    <div className="settings-model">
      {(models?.length ?? 0) > 25 && (
        <input type="search" aria-label="モデルを検索" placeholder="モデルを検索" value={search} onChange={(event) => setSearch(event.currentTarget.value)} />
      )}
      <label>
        {AGENT_PROVIDER_LABELS[provider]} のモデル
        <select value={selected ?? ""} disabled={saving || (models === null && !error)} onChange={(event) => onSelect(event.currentTarget.value)}>
          <option value="">自動</option>
          {selectedMissing && <option value={selected}>{selected}{models && "（一覧にありません）"}</option>}
          {visible.map((model) => <option key={model.id} value={model.id}>{model.label}</option>)}
        </select>
      </label>
      {models === null && !error && <p className="settings-note" role="status">モデル一覧を取得しています。</p>}
      {models?.length === 0 && <p className="settings-note">CLI から選べるモデルが返りませんでした。</p>}
      {models && models.length > 0 && visible.length === 0 && <p className="settings-note">検索に一致するモデルがありません。</p>}
      {error && (
        <>
          <p className="inline-error" role="alert">モデル一覧を取得できませんでした。{error}</p>
          <button type="button" className="btn btn-s" onClick={() => { setError(""); setAttempt(attempt + 1); }}>再取得</button>
        </>
      )}
      {provider === "open_code" && <p className="settings-note">自動では OpenCode のモデル設定、または端末で最近選んだモデルを使います。</p>}
      <AgentModelCheck key={selected ?? ""} client={client} provider={provider} disabled={saving} />
    </div>
  );
}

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
  const modelSetting = MODEL_SETTING[settings.agentProvider];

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
            <label className="settings-provider">
              AI エージェント
              <select
                value={settings.agentProvider}
                disabled={toggle.pending}
                onChange={(event) => {
                  const agentProvider = event.currentTarget.value as AgentProvider;
                  void toggle.run(() => client.updateSettings({ agentProvider }));
                }}
              >
                {Object.entries(AGENT_PROVIDER_LABELS).map(([value, label]) => (
                  <option key={value} value={value}>{label}</option>
                ))}
              </select>
            </label>
            <p className="settings-note">アシスタント・タスク実行・オートメーションの次の起動から適用します。</p>
            <AgentModelPicker
              key={settings.agentProvider}
              client={client}
              provider={settings.agentProvider}
              selected={settings[modelSetting]}
              saving={toggle.pending}
              onSelect={(model) => void toggle.run(() => client.updateSettings({ [modelSetting]: model }))}
            />
            {settings.agentProvider === "claude_code" && availableSwitches(navigator.userAgent).map((s) => {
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
          {onPersonalize && <section className="settings-section" aria-label="オートメーション">
            <h3>オートメーション</h3>
            <p className="settings-note">Belphのオートメーションの振る舞いをエージェントと対話しながら変更します。</p>
            <div>
              <button type="button" className="btn btn-primary btn-s" onClick={onPersonalize}>
                設定する
              </button>
            </div>
          </section>}
        </div>
      </section>
    </>
  );
}
