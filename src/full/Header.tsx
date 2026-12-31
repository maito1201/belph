import { ArrowLeft, MessageSquare, GitPullRequest, LayoutGrid, LoaderCircle, Milestone, Minimize2, Settings2, Workflow, type LucideIcon } from "lucide-react";
import { useState } from "react";
import type { BelphClient } from "../api/client";
import type { ChecksView, Settings, Snapshot } from "../api/types";
import belphMark from "../assets/belph-mark.png";
import { formatTime } from "./board";
import type { ObMode } from "./onboarding/types";
import { swapView } from "./onboarding/viewTransition";
import EffortDialog from "./EffortDialog";
import SettingsDialog from "./SettingsDialog";
import { AGENT_PROVIDER_LABELS } from "../api/types";
import { useAction } from "./useAction";

export type FullView = "board" | "pr" | "dev" | "automation";

export interface HeaderProps {
  boardActions?(slot: HTMLSpanElement | null): void;
  snapshot: Snapshot;
  client: BelphClient;
  view: FullView;
  onViewChange(view: FullView): void;
  chatOpen: boolean;
  toggleChat?: () => void;
  /** 本体に出ている対話（初期設定・パーソナライズ設定）。ふだんの画面では null */
  dialogue: ObMode | null;
  /** 対話の最後に、これから使うふだんの画面を見せている */
  preview: boolean;
  /** パーソナライズ設定の対話を途中でやめて、ふだんの画面へ戻る */
  onLeave(): void;
}

const VIEWS: { key: FullView; label: string; icon: LucideIcon }[] = [
  { key: "board", label: "ボード", icon: LayoutGrid },
  { key: "dev", label: "開発", icon: Milestone },
  { key: "pr", label: "PR", icon: GitPullRequest },
  { key: "automation", label: "オートメーション", icon: Workflow },
];

export default function Header({ client, view, onViewChange, chatOpen, toggleChat, dialogue, preview, onLeave, boardActions }: HeaderProps) {
  const { run, error } = useAction();

  return (
    <header className="topbar">
      <div className="topbar-brand">
        <img className="topbar-mark" src={belphMark} width={20} height={20} alt="" />
        <span className="logo">Belph</span>
      </div>
      <span className="topbar-divider" aria-hidden="true" />
      {/* 対話の間は本体にビューが無いので、切り替えを出さない。変更の対話は、同じ場所から途中で戻れる。
          対話の最後は、これから使う切り替えを見せる（本体はまだ対話なので、押せない） */}
      {dialogue === "edit" && (
        <button type="button" className="btn btn-ghost btn-s topbar-leave" onClick={onLeave}>
          <ArrowLeft width={14} height={14} aria-hidden="true" />
          {VIEWS.find(item => item.key === view)?.label}に戻る
        </button>
      )}
      {(!dialogue || preview) && (
        <div className={dialogue ? "view-switch is-preview" : "view-switch"} role="group" aria-label="表示の切り替え" inert={dialogue !== null}>
          {VIEWS.map((v) => {
            const Icon = v.icon;
            return (
              <button
                key={v.key}
                type="button"
                className="view-btn"
                aria-pressed={view === v.key}
                onClick={() => onViewChange(v.key)}
              >
                <Icon width={14} height={14} aria-hidden="true" />
                {v.label}
              </button>
            );
          })}
        </div>
      )}
      <div className="topbar-right">
        {!dialogue && view === "board" && <span className="board-actions" ref={boardActions} />}
        {!dialogue && toggleChat && (
          <button type="button" className="view-btn" aria-expanded={chatOpen} onClick={toggleChat}>
            <MessageSquare width={14} height={14} aria-hidden="true" />
            アシスタント
          </button>
        )}
        {error && (
          <span className="inline-error" role="alert">
            ミニ表示への切り替えに失敗しました: {error}
          </span>
        )}
        <button
          type="button"
          className="icon-btn"
          onClick={() => void run(() => client.setMode("mini"))}
          aria-label="ミニ表示にする"
          title="ミニ表示"
        >
          <Minimize2 aria-hidden="true" />
        </button>
      </div>
    </header>
  );
}

type ToggleKey = keyof Pick<Settings, "autopilot">;

const TOGGLES: { key: ToggleKey; label: string; title: string }[] = [
  {
    key: "autopilot",
    label: "自動実行",
    title:
      "オフでも、直接依頼した仕事と再開予約は動きます。オンにすると新着への着手と PR のレビュー・修正も任せられます。PR レビューだけを止めるのは図の「PR レビューを回す」です。",
  },
];

/** 直近7日の推進力。AI が自分で再開させた回数と、人に回した回数 */
function DriveSummary({ drive, onOpen }: { drive: Snapshot["engine"]["drive"]; onOpen?: () => void }) {
  const title =
    `直近7日: 推進役が再開 ${drive.pushed}・見張りで再開 ${drive.unblocked}・エラーのやり直し ${drive.retried} / ` +
    `推進役が人に回した ${drive.handedOff}・人の返事 ${drive.humanReplies}`;
  return (
    <button type="button" className="statusbar-item effort-open" disabled={!onOpen} onClick={onOpen}
      title={title} aria-label={`仕事の実績を開く · ${title}`} aria-haspopup="dialog">
      仕事の実績
    </button>
  );
}

export interface StatusBarProps {
  checks: ChecksView | null;
  settingsOpen: boolean;
  setSettingsOpen(open: boolean): void;
  onOpenTask?: (id: number) => void;
  snapshot: Snapshot;
  client: BelphClient;
  settingsDisabled: boolean;
  /** パーソナライズ設定の対話を始める。対話の間は null */
  onPersonalize: (() => void) | null;
}

export function StatusBar({ snapshot, checks, client, settingsOpen, setSettingsOpen, settingsDisabled, onPersonalize, onOpenTask }: StatusBarProps) {
  const [reportOpen, setReportOpen] = useState(false);
  const { run, pending, error } = useAction();
  const { engine, settings } = snapshot;
  const usage = engine.rateLimitUtilization;
  const usageProvider = settings.agentProvider === "claude_code" ? "Claude" : AGENT_PROVIDER_LABELS[settings.agentProvider];
  const usageLabel = `${usageProvider} の5時間枠の使用率`;
  const usagePct = usage != null ? Math.round(Math.min(Math.max(usage, 0), 1) * 100) : null;

  return (
    <footer className="statusbar">
      <div className="statusbar-left">
        <DriveSummary drive={engine.drive} onOpen={onOpenTask ? () => setReportOpen(true) : undefined} />
        {reportOpen && onOpenTask && <EffortDialog snapshot={snapshot} checks={checks} client={client}
          onClose={() => setReportOpen(false)} onOpenTask={onOpenTask} />}
        {Object.keys(engine.agents).length > 0 ? (
          <span className="statusbar-item" role="status">
            <LoaderCircle className="spin" width={12} height={12} aria-hidden="true" />
            {Object.values(engine.agents).join("・")}が動作中
          </span>
        ) : (
          engine.lastBeatAt && (
            <span className="statusbar-item">
              タスク確認時刻 <span className="num">{formatTime(engine.lastBeatAt)}</span>
            </span>
          )
        )}
        {usagePct != null && (
          <span className="statusbar-item" title={engine.resumeAtLimitUnknown ? usageLabel + " · 更新時刻は未定" : engine.rateLimitExpiresAt ? `${usageLabel} · ${formatTime(new Date(engine.rateLimitExpiresAt * 1000).toISOString())} に再判定` : usageLabel}>
            5時間枠
            <span
              className="usage-bar"
              role="meter"
              aria-label={usageLabel}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={usagePct}
            >
              <span className={usagePct >= 80 ? "usage-fill usage-fill-high" : "usage-fill"} style={{ width: `${usagePct}%` }} />
            </span>
            <span className="num">{usagePct}%</span>
          </span>
        )}
      </div>
      <div className="statusbar-right">
        {error && (
          <span className="inline-error" role="alert">
            設定の変更に失敗しました: {error}
          </span>
        )}
        {TOGGLES.map((t) => {
          const on = settings[t.key];
          return (
            <button
              key={t.key}
              type="button"
              role="switch"
              aria-checked={on}
              aria-label={t.label}
              className="switch"
              disabled={pending}
              title={t.title}
              onClick={() => void run(() => client.updateSettings({ [t.key]: !on }))}
            >
              <span className="switch-track" aria-hidden="true">
                <span className="switch-knob" />
              </span>
              {t.label}
            </button>
          );
        })}
        <button
          type="button"
          className="icon-btn statusbar-settings"
          aria-label="設定"
          title="設定（AI エージェント・オートメーション）"
          aria-haspopup="dialog"
          aria-expanded={settingsOpen}
          disabled={settingsDisabled}
          onClick={() => setSettingsOpen(true)}
        >
          <Settings2 aria-hidden="true" />
        </button>
      </div>
      {settingsOpen && (
        <SettingsDialog
          tasks={snapshot.tasks}
          onOpenTask={onOpenTask}
          settings={settings}
          client={client}
          onClose={() => setSettingsOpen(false)}
          // 設定の箱が対話のステージに形を変えるように、閉じるのと対話を始めるのを1度に入れ替える
          onPersonalize={onPersonalize ? () =>
            swapView(() => {
              setSettingsOpen(false);
              onPersonalize();
            })
          : undefined}
        />
      )}
    </footer>
  );
}
