// フルサイズ表示: タスクボード + アシスタントのチャット。初期設定とパーソナライズ設定の間は、本体を対話の画面に替える
import { TriangleAlert } from "lucide-react";
import { stopBoardMotion } from "./ticketMotion";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { BelphClient } from "../api/client";
import { AGENT_PROVIDER_LABELS } from "../api/types";
import BelphMark from "../components/BelphMark";
import { computeOverview, handlingStep, lateResumeReset, taskWaitReason } from "../lib/overview";
import { useBelph } from "../state/useBelph";
import AutomationView, { type WorkflowDraft } from "./AutomationView";
import { watchSchedule } from "./workflowGraph";
import StartupWaits from "./StartupWaits";
import BoardView from "./BoardView";
import { showFromTop } from "./BoardReturn";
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
import { reducedMotion, swapView } from "./onboarding/viewTransition";
import { errorText } from "./board";
import { useChecks } from "./useChecks";
import { taskResumeWindow } from "../lib/rateLimit";
import { useResumeExpiry } from "../lib/useResumeExpiry";
import { useTicketRequest } from "./useTicketRequest";
import "./full.css";

interface ChatDraft {
  text: string;
  sending?: boolean;
  error?: string;
}

export default function FullApp({ client }: { client: BelphClient }) {
  const { snapshot, streaming } = useBelph(client);
  useResumeExpiry(snapshot);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [chatOpen, setChatOpen] = useState<boolean | null>(null);
  const [view, setView] = useState<FullView>("board");
  // null は通常のチャット。入力文から相談先を推測せず、送信の結果も元の欄にだけ反映する。
  const [consultId, setConsultId] = useState<number | null>(null);
  const [workflowDraft, setWorkflowDraft] = useState<WorkflowDraft>();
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

  const [arrival, setArrival] = useState(0);
  const [absent, setAbsent] = useState<number | null>(null);
  const workspace = useRef<HTMLElement>(null);
  const [boardActions, setBoardActions] = useState<HTMLSpanElement | null>(null);
  const origin = useRef<HTMLElement | null>(null);
  const returnTo = useRef<number | null>(null);
  const selectedRowElement = useRef<HTMLElement | null>(null);
  const previousView = useRef(view);
  const laneOffsets = useRef(new Map<HTMLElement, number>());
  // 列の高さが変わるとブラウザーがスクロール量を丸める。開く操作の時点で保存する。
  const rememberBoard = useCallback(() => {
    const main = workspace.current;
    if (!main?.classList.contains("has-composer")) return;
    for (const lane of main.querySelectorAll<HTMLElement>(".bcol-body")) {
      laneOffsets.current.set(lane, lane.scrollTop);
    }
  }, []);
  const wasOverview = useRef(false);
  const closeDrawer = useCallback(() => {
    returnTo.current = selectedId;
    setSelectedId(null);
  }, [selectedId]);
  const openTask = useCallback((id: number) => {
    rememberBoard();
    origin.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setAbsent(null);
    setSelectedId(id);
  }, [rememberBoard]);
  useLayoutEffect(() => {
    const main = workspace.current;
    const last = previousView.current;
    previousView.current = view;
    if (!main) return;
    const lanes = laneOffsets.current;
    if (last !== view) lanes.clear();
    if (main.classList.contains("has-composer") && lanes.size) {
      for (const lane of main.querySelectorAll<HTMLElement>(".bcol-body")) {
        const top = lanes.get(lane);
        if (top !== undefined) lane.scrollTop = top;
      }
      lanes.clear();
    }
    if (last !== view) {
      main.querySelector(".board")?.scrollTo?.(0, 0);
      if (!reducedMotion()) {
        const order: FullView[] = ["board", "dev", "pr", "automation"];
        const x = order.indexOf(view) > order.indexOf(last) ? 14 : -14;
        main.querySelector(".board")?.animate?.(
          [{ translate: `${x}px 0` }, { translate: "0 0" }],
          { duration: 185, easing: "cubic-bezier(.2,0,0,1)", id: "change-view" },
        );
      }
    }
    // 狭い併用時は、固定した要対応の隣にも実際の仕事を残す。手で移動した後は追い直さない。
    const overview = view === "board" && main.classList.contains("has-composer");
    if (wasOverview.current && !overview && view === "board") {
      const strip = main.querySelector<HTMLElement>(".bcols");
      if (strip && strip.scrollWidth > strip.clientWidth) {
        const first = [...strip.children].filter(col => !col.classList.contains("lane-empty"))
          .sort((a, b) => a.getBoundingClientRect().left - b.getBoundingClientRect().left)[0];
        if (first) strip.scrollLeft += first.getBoundingClientRect().left - strip.getBoundingClientRect().left;
      }
    }
    wasOverview.current = overview;
    // 詳細を開いても同じ列の中で選択した一枚を追う。
    if (selectedId != null && view === "board") {
      const board = main.querySelector<HTMLElement>(".board");
      const selected = board?.querySelector<HTMLElement>(`[data-ticket="${selectedId}"]`);
      // 完了や既読で行が移ったときだけ位置を合わせる。進捗更新で一覧をスクロールし直さない。
      if (selectedRowElement.current === selected) return;
      if (board) stopBoardMotion(board);
      // 押したボタンが消えてフォーカスも失われた場合だけ、開いたままの詳細に戻す。
      if (selectedRowElement.current && document.activeElement === document.body) {
        main.querySelector<HTMLElement>(".drawer-title")?.focus({preventScroll:true});
      }
      const moved = selected && selectedRowElement.current?.dataset.ticket === selected.dataset.ticket;
      selectedRowElement.current = selected ?? null;
      if (moved && !reducedMotion()) {
        const mark = selected.matches(".bcol-done .tcard-done, .update-lane[data-state=done] .update-ticket")
          ? "var(--st-done)" : "var(--st-needs)";
        selected.animate?.([{ boxShadow:`inset 3px 0 ${mark}` }, {}],
          { duration:650, easing:"ease-out", id:"ticket-moved" });
      }
      if (!board || !selected || !board.clientHeight) return;
      if (selected.closest(".bcol-body")) {
        selected.scrollIntoView?.({block:"nearest", inline:"nearest"});
        return;
      }
      const frame = board.getBoundingClientRect();
      const bounds = selected.getBoundingClientRect();
      const originY = frame.top - board.scrollTop;
      const minTop = bounds.bottom - originY - board.clientHeight + 8;
      const maxTop = bounds.top - originY;
      // 近くの見出し・行の境界に揃え、選択先全体を残す。
      const rows = board.querySelectorAll(".bcol-head, [data-ticket], .update-filter, .board-updates > summary");
      const start = [...rows].map(el => el.getBoundingClientRect().top - originY)
        .find(y => y >= minTop && y <= maxTop);
      board.scrollTop = minTop <= 0 ? 0 : Math.max(0, (start ?? maxTop) - 4);
      return;
    }
    selectedRowElement.current = null;
    // 返信や再開でカードが別の列へ移った場合も同じチケットへ戻す。
    const id = returnTo.current;
    if (selectedId != null || id == null) return;
    returnTo.current = null;
    const source = origin.current;
    // カードを直接起動した場合、フォーカスが別の仕事に残っていても開いた一件へ戻す。
    const focusedTicket = source?.closest<HTMLElement>("[data-ticket]")?.dataset.ticket;
    const sameOrigin = !focusedTicket || focusedTicket === String(id);
    const target = sameOrigin && source && source !== document.body && source.isConnected
      ? source : main.querySelector<HTMLElement>(`[data-ticket="${id}"]`)
        // 絞り込んだ更新から既読の行が消えた場合は、別の仕事を選択せず一覧の見出しへ戻す。
        ?? main.querySelector<HTMLElement>(".board-updates > summary, .bcol-expand");
    target?.focus({ preventScroll:true });
    if (target && !showFromTop(target)) target.scrollIntoView?.({block:"nearest", inline:"nearest"});
    const list = target?.closest<HTMLElement>(".board");
    if (view === "board" && list?.scrollTop && target) {
      // 戻り先を残せる範囲で、上端を最寄りの見出し・行の境界に合わせる。
      const frame = list.getBoundingClientRect();
      const bounds = target.getBoundingClientRect();
      const starts = list.querySelectorAll(".bcol-head, [data-ticket], .board-updates > summary, .update-filter");
      const nearest = [...starts].flatMap(el => {
        const rect = el.getBoundingClientRect();
        // 一番下の仕事では、次の見出しまでスクロールできなくても前の行の末尾に揃えられる。
        return [rect.top - frame.top, rect.bottom - frame.top];
      })
        .filter(dy => bounds.bottom - dy <= frame.bottom - 2 && bounds.top - dy >= frame.top + 2 &&
          list.scrollTop + dy <= list.scrollHeight - list.clientHeight)
        .sort((a,b) => Math.abs(a) - Math.abs(b))[0];
      if (nearest != null) list.scrollTop += nearest;
    }
    // 回答すると列が変わる。移動先に一度だけ印を出し、読み続けられるようにする。
    if (target?.matches("[data-ticket]") && !reducedMotion()) {
      // フォーカス枠のある同じカードには、もう一つの目印を重ねない。
      if (target === source && target.matches(":focus-visible")) return;
      target.animate?.([
        { backgroundColor:"var(--bg-raised)", boxShadow:"inset 3px 0 var(--fg-muted)", offset:0 },
        { backgroundColor:"var(--bg-raised)", boxShadow:"inset 3px 0 var(--fg-muted)", offset:0.32 },
        {},
      ], { id:"return-to-ticket", duration:850, easing:"ease-out" });
    }
  }, [view, selectedId, snapshot?.tasks, snapshot?.approvals, arrival, chatOpen]);
  const checks = useChecks(client, snapshot);
  useTicketRequest(client, !!snapshot && !firstRun && !personalizing, id => {
    // 別件の承認、更新フィルター、スクロール位置を引き継がない。下書きは ReplyDrafts に残る。
    const present = snapshot?.tasks.some(t => t.id === id);
    origin.current = null;
    returnTo.current = null;
    setView("board");
    setChatOpen(false);
    setSelectedId(present ? id : null);
    setAbsent(present ? null : id);
    setArrival(n => n + 1);
  });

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

  const showChat = !selected && (chatOpen ?? (view === "board" && !snapshot.tasks.length && !snapshot.approvals.some(a => a.status === "pending")));
  const composerOnly = !showChat && !selected && view === "board";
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
    if (composerOnly) {
      rememberBoard();
      setChatOpen(true);
    }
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
  const consult = (id: number | null, text?: string) => {
    if (text) {
      const existing = drafts.get(id);
      if (existing?.sending) return;
      setDraft(id, { text: existing?.text ? existing.text + "\n" + text : text });
    }
    // 詳細の細い切替欄で使っていた位置を、相談中の広い一覧に持ち越さない。
    if (selectedId && view === "board") workspace.current?.querySelector(".board")?.scrollTo?.(0, 0);
    setSelectedId(null);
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
        boardActions={setBoardActions}
        snapshot={snapshot}
        client={client}
        view={view}
        chatOpen={showChat}
        toggleChat={selected ? undefined : () => {
          if (!showChat) rememberBoard();
          setChatOpen(!showChat);
          if (!showChat) setFocusTick(n => n + 1);
        }}
        onViewChange={next => {
          if (view === "board" && next === "board" && (selected || showChat)) {
            if (selected) closeDrawer();
            setChatOpen(null);
            return;
          }
          if (view !== next) {
            setSelectedId(null);
            setChatOpen(null);
          }
          setView(next);
        }}
        dialogue={dialogue}
        preview={preview}
        onLeave={leaveDialogue}
      />
      {absent != null && !selected && view === "board" && (
        <div className="error-band" role="status">
          <span>通知の仕事 #{absent} は現在のボードにありません。</span>
          <button type="button" className="link-btn" onClick={() => setAbsent(null)}>閉じる</button>
        </div>
      )}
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
        <main ref={workspace} data-view={view}
          data-single={view === "board" && !!selected && snapshot.tasks.length === 1 &&
            !snapshot.approvals.some(a => a.status === "pending" && a.taskId !== selected.id) || undefined}
          className={selected ? "full-main has-ticket" : showChat ? "full-main" : composerOnly ? "full-main has-composer" : "full-main full-width"}>
          <div className="board-wrap">
            <div className={view === "automation" ? "board board-flush" : "board"}>
              {view === "board" && overview.startupWaiting > 0 && (
                <StartupWaits snapshot={snapshot} onOpenTask={openTask} onSettings={() => setSettingsOpen(true)} />
              )}
              {view === "board" ? (
                <BoardView key={arrival} boardActions={boardActions} selectedId={selected?.id} snapshot={snapshot} checks={checks} client={client} onOpenTask={openTask} />
              ) : view === "pr" ? (
                <PrView selectedId={selected?.id} consultId={showChat ? consultId : null} onConsult={consult} snapshot={snapshot} client={client} checks={checks} onOpenTask={openTask} />
              ) : view === "dev" ? (
                <PhaseView selectedId={selected?.id} snapshot={snapshot} client={client} checks={checks} onOpenTask={openTask} />
              ) : (
                <AutomationView snapshot={snapshot} client={client} checks={checks} onOpenDev={() => setView("dev")}
                  resume={workflowDraft} remember={setWorkflowDraft} />
              )}
            </div>
          </div>
          {selected ? (
            <TaskDrawer
              key={arrival + "-" + selected.id}
              task={selected}
              pstack={snapshot.settings.pstack}
              resumeWindow={taskResumeWindow(snapshot.engine, selected)}
              lateReset={lateResumeReset(snapshot, selected)}
              autopilot={snapshot.settings.autopilot}
              handled={!!handlingStep(snapshot, selected)}
              waitingForWorkspace={!!selected.resumeOnceAt && snapshot.engine.resumeWaits?.[selected.id]?.at === selected.resumeOnceAt &&
                snapshot.engine.resumeWaits[selected.id].cause === "workspace"}
              waitReason={taskWaitReason(snapshot, selected, selected.watch ? watchSchedule(snapshot.workflow) : undefined)}
              client={client}
              onClose={closeDrawer}
              onConsult={consult}
              consultDraft={drafts.get(selected.id)}
              library={stages}
              row={selectedRow}
              approvals={selectedApprovals}
            />
          ) : (showChat || composerOnly) && (
            <ChatPanel
              composerOnly={composerOnly}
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
        checks={checks}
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
