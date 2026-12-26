// フルサイズ表示: タスクボード + アシスタントのチャット。初期設定とパーソナライズ設定の間は、本体を対話の画面に替える
import { TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { BelphClient } from "../api/client";
import { AGENT_PROVIDER_LABELS } from "../api/types";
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
import { diffPersonalization } from "./onboarding/diff";
import Onboarding from "./onboarding/Onboarding";
import type { Personalization } from "./onboarding/types";
import { swapView } from "./onboarding/viewTransition";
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
  // 初期設定として始まったか（最初の snapshot で決める）。完了を保存できるまで対話の画面を出し続ける。
  // 設定の onboardingDone で出し分けると、完了の保存が届いた時に、画面の入れ替え（leaveDialogue）を待たずにボードに替わる
  const [firstRun, setFirstRun] = useState<boolean | null>(null);
  if (snapshot && firstRun === null) setFirstRun(!snapshot.settings.onboardingDone);
  // パーソナライズ設定の対話に入った時の設定。対話の間だけ持ち、出る時にここから変わった物があるかを見る
  const [personalizing, setPersonalizing] = useState<Personalization | null>(null);
  // 対話が最後の拍（ふだんの画面を見せる拍）にいる間、トップバーに表示の切り替えを出す
  const [preview, setPreview] = useState(false);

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
  const dialogue = firstRun ? "setup" : personalizing ? "edit" : null;
  const startupAgent = snapshot.engine.startupAgent;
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
  // 対話を終えて、ふだんの画面へ戻る
  const leaveDialogue = () => {
    const start = personalizing;
    swapView(() => {
      setFirstRun(false);
      setPersonalizing(null);
    });
    // 変更の対話で変えた物は、右のチャットに残るように、アシスタントにまとめを言わせる
    if (start && diffPersonalization(start, { settings: snapshot.settings, workflow: snapshot.workflow }).length > 0)
      void chat.run(() => client.onboardingSay("edit_end", null, null));
  };

  return (
    <div className="full">
      <Header
        snapshot={snapshot}
        overview={overview}
        client={client}
        view={view}
        onViewChange={setView}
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
        <main className="full-main">
          <div className="board-wrap">
            <div className={view === "automation" ? "board board-flush" : "board"}>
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
            draft={draft}
            onDraftChange={setDraft}
            onSubmit={() => void submitDraft()}
            inputRef={inputRef}
            error={chat.error}
          />
        </main>
      )}
      <StatusBar
        snapshot={snapshot}
        client={client}
        settingsDisabled={dialogue === "edit"}
        onPersonalize={dialogue ? null : () => setPersonalizing({ settings: snapshot.settings, workflow: snapshot.workflow })}
      />
    </div>
  );
}
