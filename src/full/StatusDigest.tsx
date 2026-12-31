import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Clock3 } from "lucide-react";
import { StatusIcon } from "../components/icons";
import { needsDeliveryCheck, needsFileReview, handlingStep, taskWaitReason, lateResumeReset } from "../lib/overview";
import { completionFile, replyPreview, resultPreview, providerPause, retrySchedule, formatTime, checkHeadline, checkStatus, repeatedFailure, verificationConcern, resolutionSummary, STATUS_LABEL } from "./board";
import type { BoardViewProps } from "./BoardView";
import type { Task, TaskStatus } from "../api/types";
import { reviewCompletion } from "./dev";
import { scheduledResume } from "../lib/rateLimit";
import { useAction } from "./useAction";
import "./updates.css";

type Lane = TaskStatus | "handling";

type Props = BoardViewProps & {
  awaiting: ReadonlyMap<number, string>;
  visibleClosed: number[];
  attention: ReactNode;
  attentionCount: number;
  grouped?: ReadonlySet<Task>;
  reservations: ReactNode;
  children: ReactNode;
};

function AttentionNotices({ count, slot, acknowledge }: { count: number; slot?: HTMLElement | null; acknowledge(): Promise<void> }) {
  const [expanded, setExpanded] = useState(false);
  const { run, pending, error } = useAction();
  const markRead = async (button: HTMLButtonElement) => {
    const heading = button.closest(".full")?.querySelector<HTMLElement>(".attention-list .bcol-head");
    if (await run(acknowledge) && heading?.isConnected &&
        (document.activeElement === button || document.activeElement === document.body)) {
      heading.focus({preventScroll:true});
    }
  };
  const actions = (
    <div className="attention-notices">
      <button className="link-btn" type="button" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
        {expanded ? "実行中 → 要対応" : `状態の通知 ${count}件`}
      </button>
      {expanded && <button className="link-btn" type="button" disabled={pending}
        onClick={e => void markRead(e.currentTarget)}>通知{count}件を既読にする</button>}
    </div>
  );
  return <>
    {slot ? createPortal(actions, slot) : actions}
    {error && <p role="alert">{error}</p>}
  </>;
}

// 他の仕事を読んでいる間に完了しても、看板の位置を変えない。
// 題名や表示倍率で上部に収まらない場合だけ、看板の先頭で折り返す。
function FileNotice({slot, children}: {slot?: HTMLElement | null; children: ReactNode}) {
  const row = useRef<HTMLDivElement>(null);
  const [fits, setFits] = useState(true);
  useLayoutEffect(() => {
    if (!slot) return;
    const retry = () => setFits(true);
    window.addEventListener("resize", retry);
    return () => window.removeEventListener("resize", retry);
  }, [slot]);
  useLayoutEffect(() => {
    const el = row.current;
    if (!el || !slot || !fits) return;
    const check = () => {
      if (el.scrollHeight > slot.clientHeight || el.scrollWidth > slot.clientWidth) setFits(false);
    };
    check();
    const observer = new ResizeObserver(check);
    observer.observe(el);
    observer.observe(slot);
    return () => observer.disconnect();
  }, [slot, fits]);
  const notice = <div className="attention-notices file-notice" ref={row}>{children}</div>;
  return slot && fits ? createPortal(notice, slot) : notice;
}

export default function StatusDigest(props: Props) {
  const { snapshot, client, onOpenTask, awaiting } = props;
  const { run, pending, error } = useAction();
  const [opened, setOpened] = useState<Set<string> | null>(null);
  const [filter, setFilter] = useState("all");
  const items = snapshot.tasks.flatMap(task => {
    const latest = task.statusChanges?.[0];
    const digest = latest?.current === task.status ? task.statusDigest : undefined;
    const unread = task.unreadReplies;
    const missed = task.missedInstructions?.length ?? 0;
    const uncertain = task.uncertainInstructions?.length ?? 0;
    const delivery = missed + uncertain;
    const check = task.checkDigest;
    if (!digest && !check && !unread && !delivery) return [];
    const version = JSON.stringify([task.id, digest?.through, check?.through]);
    const handling = handlingStep(snapshot, task);
    const approval = awaiting.has(task.id);
    const reviewFile = needsFileReview(task);
    const decision = approval || (!handling && task.status === "needs_you");
    const blocked = !approval && !handling && task.status === "blocked";
    const pause = !approval && !handling && providerPause(task);
    const late = !approval && lateResumeReset(snapshot, task);
    const reason = taskWaitReason(snapshot, task);
    // 予約確定後は、停止時の「予約なし」を現在の理由として再掲しない。
    const retry = late && task.resumeOnceAt ? {
      next: "利用枠の更新前に予約が切れます",
      reason: "予約期限 " + formatTime(new Date(Date.parse(task.resumeOnceAt) + 3600000).toISOString())
        + " · 利用枠の更新予定 " + formatTime(new Date(late * 1000).toISOString()),
    } : !approval && retrySchedule(task, snapshot.settings.autopilot, undefined, reason);
    const status = approval ? "承認待ち" : reviewFile ? "ファイルの確認待ち" : pause ? "再開待ち" : retry ? retry.next : handling ? "Belph が対応中" : STATUS_LABEL[task.status];
    const transition = !digest || reviewFile || approval || handling || pause || retry ? status : digest.previous === task.status ? status + "に戻る" : STATUS_LABEL[digest.previous] + " → " + status;
    // 予約済みなら予定時刻を読む。以前の停止理由は、今答えるべき質問の欄に出さない。
    const scheduled = retry && !late && !reason && scheduledResume(task);
    const question = awaiting.get(task.id) ?? (pause ? pause.title : scheduled ? null : retry ? retry.reason :
      decision ? task.needs : blocked ? task.blocker : null);
    const repeated = repeatedFailure(task);
    const priority = approval ? 7 : delivery || reviewFile ? 6 : decision && !pause && !late ? 5 : decision ? 4 : blocked ? 3 : !handling && (repeated || (check && !check.recovered)) ? 2 : unread ? 1 : 0;
    // 送信確認は完了後も要対応。予約・判定待ちを本人の判断や実行中に数えない。
    const lane: Lane = decision || delivery || reviewFile ? "needs_you" : handling ? "handling" : task.status;
    return [{ task, lane, question, repeated, digest, check, version, latest, unread, missed, uncertain, delivery, priority, blocked, transition, pause, retry,
      decision, scheduled, next: approval || retry ? null : handling }];
  }).sort((a,b) => b.priority - a.priority || (b.unread?.lastId ?? 0) - (a.unread?.lastId ?? 0)
    || (b.check?.through ?? 0) - (a.check?.through ?? 0)
    || (b.digest?.through ?? 0) - (a.digest?.through ?? 0) || a.task.rank - b.task.rank);
  if (!items.length && opened) setOpened(null);
  type Item = (typeof items)[number];
  const filters: [string, string, (item: Item) => boolean][] = [
    ["all", "すべて", () => true],
    ["delivery", "送信の確認", i => !!i.delivery],
    ["unread", "未読の返答", i => !!i.unread],
    ["blocked", "ブロック", i => i.blocked],
    ["checks", "検証の変化", i => !!i.check],
    ["done", "完了", i => i.task.status === "done" && !needsFileReview(i.task)],
  ];
  const matches = filters.find(([key]) => key === filter) ?? filters[0];
  const visible = items.filter(matches[2]);
  const changes = visible.filter(i => i.digest || i.check);
  const versions = items.filter(i => i.digest || i.check).map(i => i.version);
  const completed = items.filter(i => i.digest && i.task.status === "done" && !needsFileReview(i.task)).length;
  const checksChanged = items.filter(i => i.check).length;
  const deliveries = items.reduce((n,i) => n + i.delivery, 0);
  const replies = items.reduce((n,i) => n + (i.unread?.count ?? 0), 0);
  const direct = !opened && items.length === 1 && !versions.length && (deliveries || replies) ? items[0].task : null;
  const hidden = direct && !awaiting.has(direct.id) && !needsDeliveryCheck(direct) && !needsFileReview(direct) &&
    !props.visibleClosed.includes(direct.id) && (direct.status === "done" || direct.status === "dropped");
  const seen = changes.filter(i => opened?.has(i.version));
  const acknowledge = () => client.acknowledgeChanges(
    seen.flatMap(i => i.digest ? [i.digest.through] : []),
    seen.flatMap(i => i.check ? [i.check.through] : []),
  );
  // 問いと停止がそのまま今回の変更であれば、同じ一覧の中で通知だけを既読にする。
  // 後着・検証・別の根拠があるときは通常の更新一覧で個別に見せる。
  const sameStop = (i: Item) => !awaiting.has(i.task.id) && !i.unread &&
    !i.check && !i.delivery && !i.repeated && !i.task.resolutionSummary && !verificationConcern(i.task) &&
    i.digest?.count === 1 && i.digest.previous === "running" &&
    i.latest?.previous === "running" && (!i.latest.reason || i.latest.reason === i.task.needs);
  const simple = (i: Item) => i.decision && !i.retry && sameStop(i);
  // 予約しても停止時の通知は未読のまま。同じ通知を看板の上に移して別件を押し下げない。
  const compact = (i: Item) => simple(i) || (i.lane === "handling" && i.scheduled && sameStop(i));
  if (!opened && props.attentionCount > 0 && props.attentionCount === items.filter(i => i.decision).length && items.every(compact)) {
    return <>
      {props.attention}
      {/* 並び順だけが変わったときは展開を保つ。新しい通知を以前の操作で既読にしない。 */}
      <AttentionNotices key={versions.slice().sort().join("/")} count={items.length} slot={props.selectedId == null ? props.boardActions : null}
        acknowledge={() => client.acknowledgeChanges(items.flatMap(i => i.digest ? [i.digest.through] : []))} />
      {props.children}
    </>;
  }
  // 再読と編集の承認待ちも同じ仕事の状態変更に含まれる。仕事が一件なら看板のまま開く。
  const only = !opened && items.length === 1 ? items[0] : undefined;
  const file = only && completionFile(only.task);
  if (only && file && only.digest && !only.delivery && !only.unread && !only.check &&
      !only.decision && !only.task.resolutionSummary && !verificationConcern(only.task)) {
    const {task, digest} = only;
    const inLane = needsFileReview(task) || props.visibleClosed.includes(task.id);
    return <>
      {props.attention}
      <FileNotice key={only.version} slot={props.selectedId == null && !error ? props.boardActions : null}>
        {!inLane && <button type="button" className="update-shortcut" data-file-result={file.id} onClick={() => onOpenTask(task.id)}>
          <span>完了 · #{task.id} {task.title}</span>
          <strong data-comparison={file.comparison}>{file.label}</strong>
          <span aria-hidden="true">→</span>
        </button>}
        <button type="button" className="link-btn" disabled={pending}
          onClick={() => run(() => client.acknowledgeChanges([digest.through], []))}>
          {inLane && `#${task.id} の`}{digest.count > 1 ? `状態変更${digest.count}件を` : "完了通知を"}既読にする
        </button>
        {error && <span role="alert">{error}</span>}
      </FileNotice>
      {props.children}
    </>;
  }
  // 絞り込みに1件でも含まれない場合、見えない仕事を予約に含めない。
  const grouped = props.grouped;
  const groupedItems = visible.filter(i => grouped?.has(i.task));
  const together = grouped && groupedItems.length === grouped.size && groupedItems.every(i => simple(i) && opened?.has(i.version));
  const firstGrouped = together && groupedItems[0];
  // 絞り込み後に各仕事を一か所へ置く。列内は先に決めた優先順のまま。
  const byLane = new Map<Lane, Item[]>();
  if (opened) for (const item of visible) {
    const list = byLane.get(item.lane);
    if (list) list.push(item);
    else byLane.set(item.lane, [item]);
  }
  // 実行中の仕事がない場合、任せておける予約・判定待ちは更新確認の最後に回す。
  const running = byLane.has("running");
  const columns: Lane[][] = [
    ["needs_you"], ["todo"], running ? ["handling", "running"] : [],
    ["blocked"], ["done", "dropped"], running ? [] : ["handling"],
  ];
  const renderLane = (lane: Lane) => {
    const rows = byLane.get(lane);
    if (!rows || !opened) return null;
    const title = lane !== "handling" ? STATUS_LABEL[lane] :
      rows.every(row => scheduledResume(row.task)) ? "再開予定" : "Belph が対応中";
    return <section key={lane} className="update-lane" data-state={lane}>
      <h2 className="update-heading">
        {lane === "handling" ? <Clock3 size={14} aria-hidden="true" /> : <StatusIcon status={lane} />}
        {title}<span className="num">{rows.length}件</span>
      </h2>
      {rows.map(({ task, question, repeated, digest, check, version, latest, unread, missed, uncertain, delivery, transition, next, pause, retry }) => {
        if (firstGrouped && grouped?.has(task)) {
          return task === firstGrouped.task && <div key="resume" className="update-row">{props.reservations}</div>;
        }
        const concern = verificationConcern(task);
        const file = completionFile(task);
        const review = reviewCompletion(task, props.checks);
        const reply = replyPreview(unread?.preview, !review && digest && task.status === "done" ? latest?.reason : null);
        const sameFailure = check && !check.recovered && repeated && repeated.label === check.label && checkHeadline(repeated) === concern;
        const count = digest && !pause && !retry && digest.count > 1 ? " · 状態変更" + digest.count + "回" : "";
        const state = transition + count + (next ? " · " + next : "");
        return <div key={task.id} className="update-row">
          <button type="button" className="update-ticket" data-ticket={task.id} aria-current={props.selectedId === task.id || undefined}
            onClick={() => onOpenTask(task.id)}>
            <strong>{(digest || check) && !opened.has(version) && "新着の変更 · "}#{task.id} {task.title}</strong>
            <span className="update-state" data-heading={state === title || undefined}>{state}</span>
            {question && props.selectedId !== task.id && <span className="update-question">{question}</span>}
            {review && props.selectedId !== task.id && <span className={review.beforeMerge ? "update-question" : "update-answer"}>{review.text}</span>}
            {delivery > 0 && <span className="delivery-count">{[missed && `未送信 ${missed}件`,
              uncertain && `受信未確認 ${uncertain}件`, "自動再送なし"].filter(Boolean).join(" · ")}</span>}
            {check && <span className={check.recovered ? undefined : "update-risk"}>{formatTime(check.at)} · {check.label} · {check.recovered ? "連続失敗後に正常終了" : "連続失敗を検出"}
              {sameFailure && ` · ${checkStatus(repeated)}${repeated.diagnosisAt ? " · 調査依頼済み" : ""}`}
              {check.failures + check.recoveries > 1 && `（期間中の連続失敗 ${check.failures}件・正常終了 ${check.recoveries}件）`}
            </span>}
            {file && props.selectedId !== task.id && <span data-comparison={file.comparison}>
              <bdi dir="ltr">{file.fileName}</bdi> · {file.label}
            </span>}
            {concern && !sameFailure && <span>{concern}</span>}
            {unread && props.selectedId !== task.id && <span className="update-answer">{reply ? "返答 · " + reply : "未読の返答 " + unread.count + "件"}</span>}
            {digest && latest && !retry && !pause && <span>{formatTime(latest.at)}{!awaiting.has(task.id) && !review && latest.reason && latest.reason !== question && !providerPause(task) && " · " + (task.status === "done" ? resultPreview(latest.reason) : latest.reason)}</span>}
            {digest && !concern && task.resolutionSummary && <span>{resolutionSummary(task)} · {task.resolutionSummary.latest}</span>}
          </button>
        </div>;
      })}
    </section>;
  };
  return (
    <>
    {!opened && props.attention}
    {direct ? hidden && <button type="button" className="update-shortcut" onClick={() => onOpenTask(direct.id)}>
      {deliveries ? <strong className="delivery-count">指示の送信を確認 {deliveries}件</strong> : <strong>未読の返答 {replies}件</strong>}
      <span>#{direct.id} {direct.title}</span>
      <span aria-hidden="true">→</span>
    </button> : items.length > 0 && <details className="board-updates" open={opened !== null}>
      <summary onClick={e => {
        e.preventDefault();
        setOpened(opened ? null : new Set(versions));
        setFilter("all");
      }}>
        {opened && <b>すべての仕事に戻る</b>}
        <strong>更新のある仕事 {items.length}件</strong>
        {deliveries ? (opened || !props.attention) && <span className="delivery-count">指示の送信を確認 {deliveries}件</span>
          : replies ? <span>未読の返答 {replies}件</span>
          : checksChanged ? <span>検証に変化 {checksChanged}件</span>
          : completed > 0 && completed < items.length && <span>うち完了 {completed}件</span>}
      </summary>
      {opened && (items.length > 1 || filter !== "all") && <div className="update-filter">
        <label>表示する仕事
          <select value={filter} onChange={e => setFilter(e.target.value)}>
            {filters.map(([key, label, test]) => {
              const count = items.filter(test).length;
              return <option key={key} value={key} disabled={!count}>{label}（{count}件）</option>;
            })}
          </select>
        </label>
        {filter !== "all" && <span role="status">{visible.length ? `${items.length}件中 ${visible.length}件を表示` : "該当する更新はありません"}</span>}
      </div>}
      {opened && <div className="update-list" key={filter} onKeyDown={e => {
        if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || !["ArrowUp","ArrowDown"].includes(e.key)) return;
        e.stopPropagation();
        const rows = [...e.currentTarget.querySelectorAll<HTMLButtonElement>("[data-ticket]")];
        const current = rows.indexOf(e.target as HTMLButtonElement);
        if (current < 0) return;
        e.preventDefault();
        rows[current + (e.key === "ArrowDown" ? 1 : -1)]?.focus();
      }}>
        {columns.map(column => column.some(key => byLane.has(key)) &&
          <div className="update-column" key={column[0]}>{column.map(renderLane)}</div>)}
      </div>}
      {opened && changes.length > 0 && <footer>
        {filter !== "all" && <span>表示中の仕事のみ</span>}
        {changes.some(i => i.unread || awaiting.has(i.task.id)) && <span>返答の既読や操作の承認は含みません</span>}
        {seen.length < changes.length && <button className="link-btn" type="button" onClick={() => setOpened(new Set([...opened, ...changes.map(i => i.version)]))}>
          新しい変更 {changes.length - seen.length}件も含める
        </button>}
        <button className="link-btn" type="button" disabled={!seen.length || pending}
          onClick={() => run(acknowledge)}>
          変更通知 {seen.length}件を既読にする
        </button>
      </footer>}
      {error && <p role="alert">{error}</p>}
    </details>}
    {!opened && props.children}
    </>
  );
}
