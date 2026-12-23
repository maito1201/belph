// フルサイズ表示: タスクボード + アシスタントのチャット
import { Info, TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { BelphClient } from "../api/client";
import BelphMark from "../components/BelphMark";
import { computeOverview } from "../lib/overview";
import { useBelph } from "../state/useBelph";
import AutomationView from "./AutomationView";
import BoardView from "./BoardView";
import ChatPanel from "./ChatPanel";
import PhaseView from "./PhaseView";
import PrView from "./PrView";
import Header, { StatusBar, type FullView } from "./Header";
import TaskDrawer from "./TaskDrawer";
import { buildPipeline } from "./dev";
import { useAction } from "./useAction";
import { useChecks } from "./useChecks";
import "./full.css";

export default function FullApp({ client }: { client: BelphClient }) {
  const { snapshot, streaming } = useBelph(client);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [view, setView] = useState<FullView>("board");
  const [draft, setDraft] = useState("");
  const [focusTick, setFocusTick] = useState(0);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const chat = useAction();

  // 「アシスタントに相談」で入れた文の末尾にカーソルを置く
  useEffect(() => {
    const el = inputRef.current;
    if (!focusTick || !el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  }, [focusTick]);

  const closeDrawer = useCallback(() => setSelectedId(null), []);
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
  const onboarding = !snapshot.settings.onboardingDone;
  const selected = selectedId != null ? snapshot.tasks.find((t) => t.id === selectedId) : undefined;
  const stages = snapshot.settings.phaseRules;
  // 開いたチケットが載っている開発ビュー・PR ビューの行（開発のチケット・その PR のレビュー・修正のどれを開いても同じ行）
  const selectedRow = selected
    ? ((() => {
        const pipe = buildPipeline(snapshot.tasks, stages, checks);
        return [...pipe.open, ...pipe.closed, ...pipe.prs].find((r) => r.task.id === selected.id || r.gate?.id === selected.id || r.fix?.id === selected.id);
      })() ?? null)
    : null;

  const send = (text: string) => chat.run(() => client.sendChat(text));
  const submitDraft = async () => {
    const text = draft.trim();
    if (!text) return;
    setDraft("");
    // 送れなかったら書いた文を戻す
    if (!(await send(text))) setDraft((d) => d || text);
  };
  const consult = (id: number) => {
    const prefix = `#${id} について: `;
    setDraft((d) => (d.startsWith(prefix) ? d : prefix + d));
    setFocusTick((n) => n + 1);
  };

  return (
    <div className={onboarding ? "full full-onboarding" : "full"}>
      <Header snapshot={snapshot} overview={overview} client={client} view={view} onViewChange={setView} />
      {snapshot.engine.lastError && (
        <div className="error-band" role="alert">
          <TriangleAlert width={14} height={14} aria-hidden="true" />
          <span>{snapshot.engine.lastError}</span>
        </div>
      )}
      <main className="full-main">
        <div className="board-wrap">
          <div className={view === "automation" ? "board board-flush" : "board"}>
            {onboarding && (
              <div className="onboarding-hint">
                <Info width={14} height={14} aria-hidden="true" />
                <p>初期設定: 右のアシスタントに普段の業務と、タスクの取得元（GitHub・Slack など）を伝えてください。</p>
              </div>
            )}
            {view === "board" ? (
              <BoardView snapshot={snapshot} client={client} onOpenTask={setSelectedId} />
            ) : view === "pr" ? (
              <PrView snapshot={snapshot} client={client} checks={checks} onOpenTask={setSelectedId} />
            ) : view === "dev" ? (
              <PhaseView snapshot={snapshot} client={client} checks={checks} onOpenTask={setSelectedId} />
            ) : (
              <AutomationView snapshot={snapshot} client={client} checks={checks} onOpenDev={() => setView("dev")} />
            )}
          </div>
          {selected && (
            <>
              <div className="drawer-scrim" onClick={closeDrawer} aria-hidden="true" />
              <TaskDrawer
                task={selected}
                client={client}
                onClose={closeDrawer}
                onConsult={consult}
                library={stages}
                row={selectedRow}
                awaitingApproval={
                  snapshot.approvals.find((a) => a.status === "pending" && a.taskId === selected.id)?.summary ?? null
                }
              />
            </>
          )}
        </div>
        <ChatPanel
          messages={snapshot.chat}
          streaming={streaming}
          busy={snapshot.engine.secretaryBusy}
          onboarding={onboarding}
          draft={draft}
          onDraftChange={setDraft}
          onSubmit={() => void submitDraft()}
          inputRef={inputRef}
          error={chat.error}
        />
      </main>
      <StatusBar snapshot={snapshot} client={client} />
    </div>
  );
}
