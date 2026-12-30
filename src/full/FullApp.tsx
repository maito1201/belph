// フルサイズ表示: タスクボード + アシスタントのチャット。初期設定とパーソナライズ設定の間は、本体を対話の画面に替える
import { TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { BelphClient } from "../api/client";
import { AGENT_PROVIDER_LABELS } from "../api/types";
import BelphMark from "../components/BelphMark";
import { computeOverview, handlingStep, taskWaitReason } from "../lib/overview";
import { useBelph } from "../state/useBelph";
import AutomationView from "./AutomationView";
import { watchSchedule } from "./workflowGraph";
import StartupWaits from "./StartupWaits";
import BoardView from "./BoardView";
import ChatPanel from "./ChatPanel";
import PhaseView from "./PhaseView";
import PrView from "./PrView";
import Header, { StatusBar, type FullView } from "./Header";
import { ReplyDrafts } from "./ReplyDrafts";
import TaskDrawer from "./TaskDrawer";
import { buildPipeline } from "./dev";
import { diffPersonalization } from "./onboarding/diff";
import Onboarding from "./onboarding/Onboarding";
import type { Personalization } from "./onboarding/types";
import { swapView } from "./onboarding/viewTransition";
import { errorText } from "./board";
import { useChecks } from "./useChecks";
import "./full.css";

interface ChatDraft {
  text: string;
  sending?: boolean;
  error?: string;
}

export default function FullApp({ client }: { client: BelphClient }) {
  const { snapshot, streaming } = useBelph(client);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [chatOpen, setChatOpen] = useState<boolean | null>(null);
  const [compact, setCompact] = useState(() => window.matchMedia?.("(max-width: 1080px)")?.matches ?? false);
  useEffect(() => {
    const media = window.matchMedia?.("(max-width: 1080px)");
    const sync = () => setCompact(media.matches);
    media?.addEventListener?.("change", sync);
    return () => media?.removeEventListener?.("change", sync);
  }, []);
  const [view, setView] = useState<FullView>("board");
  // null は通常のチャット。入力文から相談先を推測せず、送信の結果も元の欄にだけ反映する。
  const [consultId, setConsultId] = useState<number | null>(null);
  const [drafts, setDrafts] = useState(() => new Map<number | null, ChatDraft>());
  const [focusTick, setFocusTick] = useState(0);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  // 初期設定として始まったか（最初の snapshot で決める）。完了を保存できるまで対話の画面を出し続ける。
  // 設定の onboardingDone で出し分けると、完了の保存が届いた時に、画面の入れ替え（leaveDialogue）を待たずにボードに替わる
  const [firstRun, setFirstRun] = useState<boolean | null>(null);
  if (snapshot && firstRun === null) setFirstRun(!snapshot.settings.onboardingDone);
  // パーソナライズ設定の対話に入った時の設定。対話の間だけ持ち、出る時にここから変わった物があるかを見る
  const [personalizing, setPersonalizing] = useState<Personalization | null>(null);
  // 対話が最後の拍（ふだんの画面を見せる拍）にいる間、トップバーに表示の切り替えを出す
  const [preview, setPreview] = useState(false);

  // 相談先を切り替えたときは、復元した文の末尾から続きを書けるようにする。
  useEffect(() => {
    const el = inputRef.current;
    if (!focusTick || !el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  }, [focusTick]);

  const closeDrawer = useCallback(() => setSelectedId(null), []);
  const openTask = useCallback((id: number) => setSelectedId(id), []);
  const checks = useChecks(client, snapshot);

  if (!snapshot) {
    return (
      <div className="full-loading">
        <BelphMark mood="sleeping" size={32} />
        <p>読み込み中</p>
      </div>
    );
  }

  const overview = computeOverview(snapshot);
  const dialogue = firstRun ? "setup" : personalizing ? "edit" : null;
  const startupAgent = snapshot.engine.startupAgent;
  const selected = selectedId != null ? snapshot.tasks.find((t) => t.id === selectedId) : undefined;
  const selectedApprovals = selected ? snapshot.approvals.filter((a) => a.status === "pending" && a.taskId === selected.id) : [];
  const stages = snapshot.settings.phaseRules;
  // 開いたチケットが載っている開発ビュー・PR ビューの行（開発のチケット・その PR のレビュー・修正のどれを開いても同じ行）
  const selectedRow = selected
    ? ((() => {
        const pipe = buildPipeline(snapshot.tasks, stages, checks);
        return [...pipe.open, ...pipe.closed, ...pipe.prs].find((r) => r.task.id === selected.id || r.gate?.id === selected.id || r.fix?.id === selected.id);
      })() ?? null)
    : null;

  const showChat = !selected && (chatOpen ?? (view === "board" && (!compact || !snapshot.tasks.length)));
  const draft = drafts.get(consultId) ?? { text: "" };
  const setDraft = (id: number | null, value?: ChatDraft) => {
    setDrafts(current => {
      const next = new Map(current);
      if (value && (value.text || value.sending || value.error)) next.set(id, value);
      else next.delete(id);
      return next;
    });
  };
  const submitDraft = async () => {
    const text = draft.text.trim();
    if (!text || draft.sending) return;
    const prefix = consultId === null ? "" : `#${consultId} について: `;
    setDraft(consultId, { text: "", sending: true });
    try {
      await client.sendChat(text.startsWith(prefix) ? text : prefix + text);
      setDraft(consultId);
      setConsultId(current => current === consultId ? null : current);
    } catch (e) {
      setDraft(consultId, { text: draft.text, error: errorText(e) });
    }
  };
  const consult = (id: number | null) => {
    closeDrawer();
    setChatOpen(true);
    setConsultId(id);
    setFocusTick((n) => n + 1);
  };
  // 対話を終えて、ふだんの画面へ戻る
  const leaveDialogue = () => {
    const start = personalizing;
    swapView(() => {
      if (firstRun) setChatOpen(true);
      setFirstRun(false);
      setPersonalizing(null);
    });
    // 変更の対話で変えた物は、右のチャットに残るように、アシスタントにまとめを言わせる
    if (start && diffPersonalization(start, { settings: snapshot.settings, workflow: snapshot.workflow }).length > 0)
      void client.onboardingSay("edit_end", null, null).catch(e => {
        setDrafts(current => new Map(current).set(null, { text: "", ...current.get(null), error: errorText(e) }));
      });
  };

  return (
    <div className="full">
      <ReplyDrafts tasks={snapshot.tasks} approvals={snapshot.approvals}>
      <Header
        snapshot={snapshot}
        client={client}
        view={view}
        chatOpen={showChat}
        toggleChat={selected ? undefined : () => {
          setChatOpen(!showChat);
          if (!showChat) setFocusTick(n => n + 1);
        }}
        onViewChange={next => {
          if (view !== next) {
            closeDrawer();
            setChatOpen(null);
          }
          setView(next);
        }}
        dialogue={dialogue}
        preview={preview}
        onLeave={leaveDialogue}
      />
      {snapshot.engine.lastError && (
        <div className="error-band" role="alert">
          <TriangleAlert width={14} height={14} aria-hidden="true" />
          <span>{snapshot.engine.lastError}</span>
        </div>
      )}
      {dialogue === "setup" && startupAgent ? (
        <p className="startup-agent-check" role="status">{AGENT_PROVIDER_LABELS[startupAgent]} の応答を確認しています。</p>
      ) : dialogue ? (
        <Onboarding key={dialogue} snapshot={snapshot} client={client} mode={dialogue} streaming={streaming} onPreview={setPreview} onFinish={leaveDialogue} />
      ) : (
        <main className={selected ? "full-main has-ticket" : showChat ? "full-main" : "full-main full-width"}>
          <div className="board-wrap">
            <div className={view === "automation" ? "board board-flush" : "board"}>
              {view === "board" && overview.startupWaiting > 0 && (
                <StartupWaits snapshot={snapshot} onOpenTask={openTask} onSettings={() => setSettingsOpen(true)} />
              )}
              {view === "board" ? (
                <BoardView selectedId={selected?.id} snapshot={snapshot} client={client} onOpenTask={openTask} />
              ) : view === "pr" ? (
                <PrView onConsult={consult} snapshot={snapshot} client={client} checks={checks} onOpenTask={openTask} />
              ) : view === "dev" ? (
                <PhaseView snapshot={snapshot} client={client} checks={checks} onOpenTask={openTask} />
              ) : (
                <AutomationView snapshot={snapshot} client={client} checks={checks} onOpenDev={() => setView("dev")} />
              )}
            </div>
          </div>
          {selected ? (
            <TaskDrawer
              key={selected.id}
              task={selected}
              pstack={snapshot.settings.pstack}
              autopilot={snapshot.settings.autopilot}
              handled={!!handlingStep(snapshot, selected)}
              waitReason={taskWaitReason(snapshot, selected, selected.watch ? watchSchedule(snapshot.workflow) : undefined)}
              client={client}
              onClose={closeDrawer}
              onConsult={consult}
              library={stages}
              row={selectedRow}
              approvals={selectedApprovals}
            />
          ) : showChat && (
            <ChatPanel
              messages={snapshot.chat}
              streaming={streaming}
              busy={snapshot.engine.secretaryBusy}
              draft={draft.text}
              sending={draft.sending}
              consultation={consultId === null ? undefined : { id: consultId, title: snapshot.tasks.find(task => task.id === consultId)?.title, close: () => consult(null) }}
              onDraftChange={text => setDraft(consultId, { text })}
              onSubmit={() => void submitDraft()}
              inputRef={inputRef}
              error={draft.error ?? null}
            />
          )}
        </main>
      )}
      <StatusBar
        settingsOpen={settingsOpen}
        setSettingsOpen={setSettingsOpen}
        onOpenTask={dialogue ? undefined : openTask}
        snapshot={snapshot}
        client={client}
        settingsDisabled={dialogue === "edit"}
        onPersonalize={dialogue ? null : () => setPersonalizing({ settings: snapshot.settings, workflow: snapshot.workflow })}
      />
      </ReplyDrafts>
    </div>
  );
}
