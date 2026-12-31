import { ChevronRight, X } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState, type SyntheticEvent } from "react";
import type { BelphClient, PstackCatalog } from "../api/client";
import { AGENT_PROVIDER_LABELS, type AgentModel, type AgentProvider, type PhaseRule, type Settings, type Task } from "../api/types";
import { SOURCE_GATE } from "./dev";
import { useAction } from "./useAction";
import "./settings-pstack.css";

export interface SettingsDialogProps {
  settings: Settings;
  tasks?: Task[];
  onOpenTask?(id: number): void;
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
  const matches = (model: AgentModel) => `${model.label} ${model.id}`.toLowerCase().includes(query);
  const visible = models?.filter(model => model.id === selected || matches(model)) ?? [];
  const chosen = models?.find(model => model.id === selected);
  const current = chosen?.label || selected;
  // 長いモデル名や一覧外の ID は、1行固定の選択欄から折り返せる行に出す。
  const separate = current && (!chosen || current.length > 28);
  return (
    <div className="settings-model">
      {(models?.length ?? 0) > 25 && (
        <input type="search" aria-label="モデルを検索" placeholder="モデルを検索" value={search} onChange={(event) => setSearch(event.currentTarget.value)} />
      )}
      <label>
        {AGENT_PROVIDER_LABELS[provider]} のモデル
        <select value={selected ?? ""} disabled={saving || (models === null && !error)}
          aria-describedby={separate ? "settings-model-name" : undefined}
          onChange={(event) => onSelect(event.currentTarget.value)}>
          <option value="">自動</option>
          {separate && selected && <option value={selected}>{!chosen && models ? "一覧にないモデル" : "指定したモデル"}</option>}
          {visible.map(model => separate && model.id === selected ? null :
            <option key={model.id} value={model.id}>{model.label}</option>)}
        </select>
      </label>
      <AgentModelCheck key={selected ?? ""} client={client} provider={provider} disabled={saving} />
      {separate && <p className="settings-note" id="settings-model-name">{current}</p>}
      {models === null && !error && <p className="settings-note" role="status">モデル一覧を取得しています。</p>}
      {models?.length === 0 && <p className="settings-note">CLI から選べるモデルが返りませんでした。</p>}
      {models && models.length > 0 && !visible.some(matches) && <p className="settings-note">検索に一致するモデルがありません。</p>}
      {error && (
        <>
          <p className="inline-error" role="alert">モデル一覧を取得できませんでした。{error}</p>
          <button type="button" className="btn btn-s" onClick={() => { setError(""); setAttempt(attempt + 1); }}>再取得</button>
        </>
      )}
      {provider === "open_code" && !selected && <p className="settings-note">自動では OpenCode のモデル設定、または端末で最近選んだモデルを使います。</p>}
    </div>
  );
}

const SWITCHES: { key: SwitchKey; label: string; note: string }[] = [
  {
    key: "pstack",
    label: "pstack を使う",
    note: "完了には、実行役が検証の成功を1件以上報告する必要があります。トークン消費が増えます。",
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

function withPlaybook(rules: PhaseRule[]) {
  return rules.filter(r => r.verifier === "worker" && r.pstackPlaybook);
}

function showPstackSection(event: SyntheticEvent<HTMLDetailsElement>) {
  if (event.currentTarget.open) event.currentTarget.closest(".settings-pstack")?.scrollIntoView?.({ block: "start" });
}

// 実行ごとに記録された指定と、次に実行役を起動するときの設定を分ける。
// 手順の取得・検証の証跡は、該当するチケットの実行記録で確認する。
function PstackUse({ tasks, enabled, unavailable, open }: {
  tasks: Task[]; enabled: boolean; unavailable: boolean; open(id: number): void;
}) {
  const rows = tasks
    .filter(t => t.executor !== "human" && t.source !== SOURCE_GATE && t.status !== "done" && t.status !== "dropped")
    .map(task => ({
      task, current: task.status === "running" && !!task.pstackActive, stages: withPlaybook(task.plan ?? []),
    }))
    .filter(row => enabled || row.current || row.stages.length)
    .sort((a, b) => Number(b.current) - Number(a.current) || a.task.rank - b.task.rank);
  if (!rows.length) return null;
  const current = rows.filter(row => row.current).length;
  const others = rows.length - current;
  const future = !enabled ? "段階に指定あり・オフ" : unavailable ? "起動前に要確認" : "次の着手・再開から対象";
  return (
    <details className="pstack-use" name="pstack" onToggle={showPstackSection}>
      <summary>{[
        current && `pstack 指定で実行中 ${current}件`,
        others && `${future} ${others}件`,
      ].filter(Boolean).join(" · ")}</summary>
      {rows.map(({ task, current, stages }) => (
        <button key={task.id} type="button" className="pstack-task" data-ticket-id={task.id}
          onClick={() => open(task.id)}>
          <span className="num">#{task.id}</span>
          <span>{task.title}
            {stages.map(r => <small key={r.phase}>{r.label}で指定 · {r.pstackPlaybook}</small>)}
          </span>
          <span>{current ? "指定中" : !enabled ? "オフ" : unavailable ? "要確認" : "次回から"}</span>
          <ChevronRight size={14} aria-hidden="true" />
        </button>
      ))}
    </details>
  );
}

function PstackDetails({ catalog, settings }: { catalog: PstackCatalog; settings: Settings }) {
  const provider = settings.agentProvider;
  const assignments = withPlaybook(settings.phaseRules);
  const missing = assignments.filter(r => !catalog.playbooks?.some(book => book.name === r.pstackPlaybook));
  const groups = [
    { label: "作業別の手順", entries: catalog.playbooks ?? [] },
    { label: "利用できる補助手順", entries: catalog.guides },
  ];
  return (
    <details className="pstack-details" name="pstack" onToggle={showPstackSection}>
      <summary>手順と連携の詳細{!!missing.length && <strong> · 指定手順が未検出の型 {missing.length}件</strong>}</summary>
      <p>pstack {catalog.version ?? "版不明"} · poteto-mode 検出済み · worker.md {catalog.worker ? "あり" : "なし（任意）"}</p>
      <p>
        {provider === "claude_code"
          ? "Claude Code はプラグインの手順を読み込みます。"
          : `${AGENT_PROVIDER_LABELS[provider]} は Belph 経由でプラグインの手順を取得します。`}
        手順の取得で操作の権限は変わりません。
      </p>
      {!!assignments.length && <section className="pstack-assigned">
        <h4>段階の型で指定した手順</h4>
        <p>これから段階を決める仕事に反映します。決まっている段階は各チケットで変更できます。</p>
        <dl>{assignments.map(r => <div key={r.phase}>
          <dt>{r.label}</dt>
          <dd>{r.pstackPlaybook}{missing.includes(r) && <strong> · 未検出</strong>}</dd>
        </div>)}</dl>
      </section>}
      {groups.map(({ label, entries }) => entries.length > 0 && (
        <section key={label}>
          <h4>{label} {entries.length}件</h4>
          <dl>
            {entries.map(({ name, when }) => (
              <div key={name}>
                <dt>{when}</dt>
                <dd>{name}</dd>
              </div>
            ))}
          </dl>
        </section>
      ))}
    </details>
  );
}

function PstackProblem({ enabled, error, retry }: { enabled: boolean; error: string; retry(): void }) {
  const install = error.match(/`(claude plugin install pstack@[\w-]+)`/)?.[1];
  return (
    <div className="pstack-problem">
      <p id="pstack-state" role={enabled ? "alert" : "status"}>
        {install ? "pstack プラグインが未導入か無効です。" : error}
        {enabled && install && " 対象の実行役を起動できません。"}
        {enabled && " 復旧まで pstack をオフにできます。"}
      </p>
      <button type="button" className="link-btn" onClick={retry}>再確認</button>
      {install && (
        <details>
          <summary>プラグインの導入方法</summary>
          <p>Claude Code で pstack を有効にしてください。未導入の場合は端末で次を実行します。</p>
          <code>{install}</code>
        </details>
      )}
    </div>
  );
}

/** pstack・Claude Desktop の使い方を変える。業務の説明・自走方針・オートメーション・段階の型は、
 * ここから入るパーソナライズ設定の対話で、アシスタントに頼んで変える */
export default function SettingsDialog({ settings, client, tasks, onOpenTask, onClose, onPersonalize }: SettingsDialogProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const toggle = useAction();
  const [pstack, setPstack] = useState<{ catalog?: PstackCatalog; error?: string }>({});
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let live = true;
    client.checkPstack().then(
      (catalog) => live && setPstack({ catalog }),
      (error) => live && setPstack({ error: String(error) || "pstack を確認できませんでした。" }),
    );
    return () => { live = false; };
  }, [client, attempt]);
  const modelSetting = MODEL_SETTING[settings.agentProvider];

  useLayoutEffect(() => {
    const el = dialog.current!;
    if (el.showModal) el.showModal();
    else el.open = true;
    heading.current?.focus({ preventScroll: true });
    return () => el.close?.();
  }, []);

  return (
      <dialog ref={dialog} className="settings" aria-modal="true" aria-label="設定" onCancel={onClose}
        onClick={e => { if (e.target === e.currentTarget) onClose(); }}
        onKeyDown={e => {
          if (e.key !== "Escape" || e.nativeEvent.isComposing || e.defaultPrevented) return;
          e.stopPropagation();
          e.preventDefault();
          onClose();
        }}>
        <header className="settings-head">
          <h2 tabIndex={-1} ref={heading}>設定</h2>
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
            {availableSwitches(navigator.userAgent).filter((s) => s.key === "pstack" || settings.agentProvider === "claude_code").map((s) => {
              const on = settings[s.key];
              return (
                <div key={s.key} className={s.key === "pstack" ? "settings-switch settings-pstack" : "settings-switch"}>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={on}
                    aria-label={s.label}
                    className="switch"
                    disabled={toggle.pending || (s.key === "pstack" && !on && !pstack.catalog)}
                    aria-describedby={s.key === "pstack" ? "pstack-state" : undefined}
                    onClick={() => void toggle.run(() => client.updateSettings({ [s.key]: !on }))}
                  >
                    <span className="switch-track" aria-hidden="true">
                      <span className="switch-knob" />
                    </span>
                    {s.label}
                  </button>
                  {s.key !== "pstack" ? <p className="settings-note">{s.note}</p> : pstack.catalog ? (
                    <p id="pstack-state" className="settings-note">
                      {!on && "オンにすると"}実行役の次の起動から適用します。{s.note}
                    </p>
                  ) : pstack.error ? (
                    <PstackProblem enabled={on} error={pstack.error} retry={() => {
                      setPstack({});
                      setAttempt(n => n + 1);
                    }} />
                  ) : <p className="settings-note" id="pstack-state" role="status">pstack を確認中…</p>}
                  {s.key === "pstack" && tasks && onOpenTask && <PstackUse tasks={tasks} enabled={on} unavailable={!!pstack.error}
                    open={id => { onClose(); onOpenTask(id); }} />}
                  {s.key === "pstack" && pstack.catalog && <PstackDetails catalog={pstack.catalog} settings={settings} />}
                </div>
              );
            })}
          </section>
          {onPersonalize && <section className="settings-section settings-work" aria-label="仕事の進め方">
            <div>
              <h3>仕事の進め方</h3>
              <p className="settings-note">{settings.workProfile.trim() || settings.autoPrompts.autonomy.trim()
                ? "業務の説明と自走方針は実行役の新しい会話に、段階の型はこれから立てる計画に反映します。"
                : "業務の説明、自走方針、オートメーション、開発の段階を変更できます。"}</p>
            </div>
            <button type="button" className="btn btn-s" onClick={onPersonalize}>設定する</button>
          </section>}
        </div>
      </dialog>
  );
}
