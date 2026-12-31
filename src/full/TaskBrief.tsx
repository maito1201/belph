import { duplicateQuestion, progressQuestion } from "./question";
import { numberedChoice } from "./decisionChoice";
import { QuoteAction, useSelectedText } from "./QuoteAction";
import { useGuidePicker } from "./GuidePicker";
import type { BelphClient } from "../api/client";
import { useInstructionEdit, useReplyDraft, withGuide, instructionParts } from "./ReplyDrafts";
import { useId, useLayoutEffect, useRef, useState } from "react";
import { Clock3, ChevronDown, Reply, TriangleAlert } from "lucide-react";
import type { DecisionChoice, MessageOrigin, Task, TaskEvent, Verification, ObservedCheck } from "../api/types";
import { scheduledResume } from "../lib/rateLimit";
import { currentFinding, limitNotice, providerPause, planRequest, startCondition, automaticStep, operationConcern, normalRecheck, checkStatus, currentOutcome, formatTime, linkedCheck, STOPPED_SUFFIX, resolutionLabel, resolutionSummary, verificationSummary, watchEvidence, workProgress, verificationConcern, completionFile } from "./board";
import { SOURCE_GATE, type DevRow } from "./dev";
import { WorkspaceChoice, workspaceChanged, type WorkspaceView } from "./TaskWorkspace";

const labels: Record<string, string> = {
  improvement_selected: "改善対象に選定",
  improvement_ruled_out: "見送った案",
  improvement_search: "改善点の調査",
  improvement_withdrawn: "選定の取り消し",
  operation_issue: "操作の再確認が必要",
  operation_reconciled: "実行役が影響を再確認",
  failure_resolved: "検証失敗の解決報告",
  check_recovered: "検証失敗後に正常終了",
  answer_continued: "過去の回答を確認して続行",
  worker_reply: "実行役",
  reply_progress: "指示への途中経過",
  withdrawn_instruction: "取り消し済み",
  retry_instruction: "再開時に送信",
  launching_instruction: "再開処理中",
  pending_instruction: "送信待ち",
  steering_instruction: "実行役に送信中",
  uncertain_instruction: "受信未確認",
  instruction: "実行役への指示",
  missed_instruction: "未送信（実行終了）",
};

export function eventLabel(kind: string) {
  if (kind === "watch_ready") return "監視条件を確認して再開を決定 · ";
  if (kind === "watch_recheck") return "再開予約を取り消して監視を継続 · ";
  if (kind === "check_diagnosis") return "実行役に原因調査を依頼 · ";
  if (kind === "tool") return "操作開始 · ";
  if (kind === "tool_failed") return "操作失敗 · ";
  if (kind === "tool_cancelled") return "操作取消 · ";
  if (kind === "tool_end") return "操作終了 · ";
  if (kind === "pstack_worker") return "pstack 実行役向け手順を同梱 · ";
  if (kind === "pstack_guide") return "pstack 手順取得 · ";
  return labels[kind] ? labels[kind] + " · " : "";
}

interface Props {
  workspace?: WorkspaceView;
  scheduleResume?: {at?: number; reserve: () => void};
  focusReply?: () => void;
  pstackClient?: BelphClient;
  task: Task;
  row: DevRow | null;
  events: TaskEvent[];
  autopilot: boolean;
  waitReason?: string;
  guidanceAbove?: boolean;
  handled?: boolean;
  approval: boolean;
  busy: boolean;
  openWatch(url: string): void;
  send(message: string, step?: string, guide?: string, origin?: MessageOrigin): Promise<boolean>;
  readReplies(through: number): void;
  withdraw(eventId: number, revision?: number): Promise<void>;
  revise(eventId: number, revision: number, kind: string, text: string): Promise<boolean>;
}

export function guidance({ task: t, approval, autopilot, waitReason }: Pick<Props, "task" | "approval" | "autopilot" | "waitReason">) {
  if (approval) return { next: "" };
  if (t.status === "done") return { next: t.result ? "" : "完了の詳細は未記録です" };
  if (t.status === "dropped") return { next: "取りやめのため実行対象外です" };
  if (t.executor === "human") return { next: "" };
  if (t.source === SOURCE_GATE || t.blocker?.startsWith("レビュー待ち: ")) return { next: "" };
  if (t.status === "running" && t.executor === "background" && t.sessionId?.startsWith("opencode:"))
    return { placeholder: "OpenCode に質問・追加指示", next: "実行中の OpenCode に送ります。", button: "追加指示を送る" };
  if (t.status === "running" && t.executor === "background" && t.sessionId?.startsWith("codex:"))
    return { placeholder: "Codex に質問・追加指示", next: "実行中の Codex に送ります。", button: "追加指示を送る" };
  if (t.status === "running") return t.executor === "desktop"
    ? { placeholder: "Desktop の会話に追加指示", next: "Desktop の会話に指示を送れます", button: "追加指示を送る" }
    : { placeholder: "次の報告時に渡す質問・追加指示", next: "次の進捗報告時に追加指示を渡します", button: "追加指示を予約" };
  if (scheduledResume(t)) return { next: automaticStep(t, autopilot, waitReason) ?? "" };
  if (providerPause(t)) return { placeholder: "再開時の追加指示（任意）", next: "", button: "指示して再開" };
  const request = planRequest(t);
  if (request?.manual) return { next: "" };
  if (t.status === "needs_you" && waitReason)
    return { next: waitReason, button: "自分で回答して再開" };
  if (request) return { next: "回答をチケットに追記し、計画役に戻します", button: "計画役に回答" };
  if (t.plan === null && !t.sessionId && !t.watch && !t.retryAt) return { next: "段階が未決定です。チケットの「段階を決める」から指定できます" };
  const automatic = automaticStep(t, autopilot, waitReason);
  if (automatic) return { next: automatic, button: t.status === "todo" ? "指示して開始" : "今すぐ指示して再開" };
  if (t.status === "todo") return {
    next: startCondition(t, autopilot),
    button: "指示して開始",
  };
  if (t.status === "blocked" && t.blocker?.endsWith(STOPPED_SUFFIX))
    return { next: "手動停止中 · 自動実行では再開しません", button: "指示して再開" };
  if (t.status === "blocked") return { next: "問題の解消後に手動で再開", button: "指示して再開" };
  return { next: "判断や回答を実行役に直接渡せます", button: "回答して再開" };
}

const outcomeLabel = { failed: "失敗", unverified: "未確認", passed: "成功の報告" };

function RecheckResult({ check }: { check: ObservedCheck }) {
  return <small className="verification-link">
    {check.label} · 再検証で正常終了 · <time dateTime={check.at}>{formatTime(check.at)}</time> · 実行役の結果報告待ち
  </small>;
}

function CheckLink({ item, task }: { item: Verification; task: Task }) {
  if (!item.checkId) return null;
  const failure = item.outcome === "failed" && task.openFailures?.find(f => f.checkId === item.checkId && f.method === item.method);
  const recheck = failure && normalRecheck(task, failure);
  if (recheck) return <RecheckResult check={recheck} />;
  const check = linkedCheck(task, item);
  if (!check) return <small>報告時の記録は更新済みです。最新の実行結果を確認してください。</small>;
  return <small className="verification-link">
    {check.label} · {checkStatus(check)}{check.exitCode != null && `（終了コード ${check.exitCode}）`} · <time dateTime={check.at}>{formatTime(check.at)}</time>
  </small>;
}

function VerificationList({ items, task }: { items: Verification[]; task: Task }) {
  return <ul className="verification-list">
    {items.map((v, index) => <li key={index} data-outcome={v.outcome === "passed" && !v.checkId ? "reported" : currentOutcome(task, v)}>
      <strong>{currentOutcome(task, v) !== v.outcome ? "当時は成功・現在未確認" : outcomeLabel[v.outcome]} · {v.method}</strong>
      <span>{v.observation}</span>
      <CheckLink item={v} task={task} />
      {v.guide && <small>報告で参照した手順 · {v.guide}</small>}
    </li>)}
  </ul>;
}

function LastPlan({ task }: { task: Task }) {
  if (task.executor !== "background" || workProgress(task)) return null;
  const steps = task.previousSteps?.length ? task.previousSteps : task.workerSteps;
  if (!steps?.length) return null;
  const open = steps.filter((step) => step.status === "pending" || step.status === "inProgress");
  if (!open.length) return null;
  const title = task.status === "done" ? "完了報告時の計画" : task.previousSteps?.length ? "前回の計画" : "直近の計画";
  return <details className="worker-steps">
    <summary>
      <strong>{title} · 未完了の記載 {open.length}件</strong>
      <span>{open.find((step) => step.status === "inProgress")?.text ?? open[0].text}</span>
    </summary>
    <p>最後に届いた計画です。実施状況は実行役の報告とあわせて確認できます。</p>
    <ol>{steps.map((step, index) => (
      <li key={index} data-state={step.status}>
        <small>{{ pending: "予定", inProgress: "進行中", completed: "完了", cancelled: "取消" }[step.status]}</small>
        <span>{step.text}</span>
      </li>
    ))}</ol>
  </details>;
}

type Failure = NonNullable<Task["openFailures"]>[number];

function FailureQuestion({ failure, ask }: { failure: Failure; ask?: (text: string) => void }) {
  if (!ask) return null;
  return <button type="button" className="link-btn" onClick={() => ask(
    `検証報告 #${failure.id}「${failure.method}」の失敗（${failure.observation}）について、成果への影響と対応状況、残る確認事項を返信してください。追加の操作は不要です。`
  )}>対応状況を尋ねる文を下書きに入れる</button>;
}

function sameFailure(f: Failure, v: Verification) {
  return v.outcome === "failed" && v.checkId === f.checkId && v.method === f.method && v.observation === f.observation;
}

function hasObservedFailure(task: Task, failure: Failure) {
  return !!failure.checkId && task.observedChecks?.some(c => c.failed && c.checkId === failure.checkId);
}

function ObservedChecks({ task, ask }: {
  task: Task; ask?: (text: string) => void;
}) {
  const reports = task.brief?.verification ?? [];
  // 正常終了を照合できたら、報告の直下にコマンド・終了コード・時刻を一度だけ載せる。
  const items = task.observedChecks?.filter(c => c.failed || c.exitCode !== 0 ||
    !reports.some(v => v.outcome === "passed" && linkedCheck(task, v) === c));
  if (!items?.length) return null;
  const failed = items.filter(c => c.failed || (!c.outdated && c.exitCode != null && c.exitCode !== 0));
  const outdated = items.filter(c => c.outdated && !c.failed);
  const other = items.filter(c => !failed.includes(c) && !c.outdated);
  const normal = other.filter(c => !c.carried && c.exitCode === 0);
  const recovered = normal.filter(c => c.recovered).length;
  const carried = other.filter(c => c.carried).length;
  const unknown = other.filter(c => !c.carried && c.exitCode == null).length;
  const row = (item: ObservedCheck) => <li key={item.label} data-outcome={item.failed ? "failed" : "observed"}>
    <strong>{checkStatus(item)} · {item.label}</strong>
    {item.exitCode != null && <span>終了コード {item.exitCode}</span>}
    <time dateTime={item.at}>{formatTime(item.at)}</time>
    {item.failed && item.diagnosisAt && <small className="check-diagnosis">
      実行役に原因調査を依頼済み · <time dateTime={item.diagnosisAt}>{formatTime(item.diagnosisAt)}</time>
    </small>}
    {item.failed && item.checkId && task.openFailures?.filter(f => f.checkId === item.checkId).map(f =>
      <div className="check-diagnosis" key={f.id}>
        <small>実行役の報告 · {f.method} · <time dateTime={f.at}>{formatTime(f.at)}</time></small>
        <span>{f.observation}</span>
        {reports.filter(v => v.guide && sameFailure(f, v)).map((v, i) =>
          <small key={i}>報告で参照した手順 · {v.guide}</small>)}
        <FailureQuestion failure={f} ask={ask} />
      </div>)}
  </li>;
  return <section className="verification-report observed-checks" aria-label="検証コマンドの実行記録">
    <strong>検証コマンドの実行記録</strong>
    {failed.length > 0 && <>
      <ul className="verification-list">{failed.map(row)}</ul>
      <p>同じ条件での正常終了を確認できていません。</p>
    </>}
    {outdated.length > 0 && <>
      <ul className="verification-list">{outdated.map(row)}</ul>
      <p>最新の変更を含むか、実行役の再確認が必要です。</p>
    </>}
    {other.length > 0 && <details>
      <summary>
        {[
          normal.length && `正常終了 ${normal.length}件` + (recovered ? `（うち失敗後の再実行 ${recovered}件）` : ""),
          unknown && `終了コード不明 ${unknown}件`,
          carried && `前回の記録 ${carried}件`,
        ].filter(Boolean).join(" · ")}
      </summary>
      <ul className="verification-list">{other.map(row)}</ul>
    </details>}
  </section>;
}

function guideRecords(task: Task, events: TaskEvent[]) {
  if (!task.pstackActive) return null;
  const start = events.reduce((last, e, index) =>
    e.kind === "pstack_start" || e.kind === "pstack_mcp_start" ? index : last, -1);
  if (start < 0) return null;
  const current = events.slice(start + 1);
  const worker = current.some((e) => e.kind === "pstack_worker");
  const guides = current.filter((e) => e.kind === "pstack_guide");
  const plan = task.plan ?? [];
  const end = task.status === "done" ? plan.length : plan.findIndex(r => r.phase === task.phase) + 1;
  const stages = new Map<string, string[]>();
  for (const rule of plan.slice(0, end)) {
    if (rule.verifier !== "worker" || !rule.pstackPlaybook) continue;
    stages.set(rule.pstackPlaybook, [...(stages.get(rule.pstackPlaybook) ?? []), rule.label]);
  }
  const mcp = events[start].kind === "pstack_mcp_start";
  return guides.length || stages.size || mcp ? { guides, stages, worker, mcp } : null;
}

function GuideHistory({ events, task }: { events: TaskEvent[]; task: Task }) {
  const records = guideRecords(task, events);
  if (!records) return null;
  const { guides, stages, worker, mcp } = records;
  const received = new Set(guides.map(g => g.text));
  const entries = [...stages].map(([book, labels]) => {
    const checks = task.brief?.verification?.filter(v => v.guide === book) ?? [];
    return <p key={book}>{labels.join("・")}の指定手順 · {book.slice(9)} · {received.has(book) ? "今回取得済み" : "取得記録なし"}
      {checks.length > 0 && <small> · 直近の検証報告で参照 {checks.length}件</small>}
    </p>;
  });
  const count = [...stages.keys()].filter(name => received.has(name)).length;
  const designated = stages.size > 1 ? <details className="guide-history">
    <summary>段階の指定手順 · 今回取得 {count}/{stages.size}種類</summary>
    {entries}
    <small>現在の計画と今回の取得記録を照合しています。以前の実行で取得した手順は含みません。</small>
  </details> : entries[0];
  const missingMode = mcp && !received.has("poteto-mode");
  if (!guides.length) return <>{designated}{missingMode && <p>pstack 基本手順 · 取得記録なし</p>}</>;
  return (<>
    {designated}
    {missingMode && <p>pstack 基本手順 · 取得記録なし</p>}
    <details className="guide-history">
      <summary>今回取得した pstack 手順 · {guides.length}件</summary>
      {guides.map((guide) => <p key={guide.id}>
        <time className="num" dateTime={guide.at}>{formatTime(guide.at)}</time> · {guide.text.startsWith("playbook-")
          ? <strong>作業別手順 · {guide.text.slice("playbook-".length)}</strong> : guide.text}
        {worker && guide.text === "poteto-mode" && <small>（実行役向けの worker.md を含む）</small>}
      </p>)}
      <small>Belph が手順を返した記録です。適用結果は実行役の検証報告で確認できます。</small>
    </details>
  </>);
}

function pastChecks(task: Task, events: TaskEvent[]) {
  const phases = new Set<string | null>();
  return [...events].reverse().flatMap(({ id, verificationRecord: record }) => {
    if (!record || record.reportedAt === task.brief?.reportedAt || phases.has(record.phase)) return [];
    phases.add(record.phase);
    return [{ id, record }];
  }).slice(0, 8);
}

function VerificationHistory({ task, events, ask }: { task: Task; events: TaskEvent[]; ask?: (text: string) => void }) {
  const rows = pastChecks(task, events);
  if (!rows.length) return null;
  return <details className="guide-history">
    <summary>過去の検証 · {rows.length}件</summary>
    <small>各段階の過去の報告から検証を含む最新の1件を表示します。今回の成功件数には含めません。</small>
    {rows.map(({ id, record }) => <article className="previous-answer" key={id}>
      <strong>{record.label || "段階なし"}{record.movedTo && ` → ${record.movedTo}`} · <time dateTime={record.reportedAt}>{formatTime(record.reportedAt)}</time></strong>
      <MessageText text={record.line} />
      <ul className="verification-list">{record.checks.map((v, i) => <li key={i}>
        <strong>当時の報告 · {v.outcome === "passed" ? "成功" : outcomeLabel[v.outcome]} · {v.method}</strong>
        <span>{v.observation}</span>
        <small>{v.matchedAtReport ? "実行記録への参照あり" : "実行役の報告のみ"}{v.guide && ` · ${v.guide}`}</small>
        {ask && <button type="button" className="link-btn" onClick={() => ask(
          `${formatTime(record.reportedAt)}の${record.label || "報告"}で「${v.method}」の結果は「${v.observation}」でした。その後の変更を踏まえて今も有効か、根拠を添えて返信してください。追加の操作や再実行は不要です。`
        )}>この検証の再確認を下書きに入れる</button>}
      </li>)}</ul>
    </article>)}
  </details>;
}

export function hasCheckDetails(task: Task, events: TaskEvent[]) {
  return !!(operationConcern(task) || task.resolutionSummary || task.openFailures?.length || pastChecks(task, events).length || task.observedChecks?.length || task.brief?.verification?.length || events.some(e => ["check_recovered", "failure_resolved", "operation_issue", "operation_reconciled"].includes(e.kind)) ||
    guideRecords(task, events));
}

function OpenFailures({ task, ask }: { task: Task; ask?: (text: string) => void }) {
  const rows = task.openFailures?.filter(f => !hasObservedFailure(task, f) &&
    !task.brief?.verification?.some(v => sameFailure(f, v)));
  if (!rows?.length) return null;
  return <section className="verification-report" aria-label="以前の報告から未解決の検証">
    <strong>以前の報告から未解決 · {rows.length}件</strong>
    <ul className="verification-list">{rows.map(f => {
      const recheck = normalRecheck(task, f);
      return <li key={f.id} data-outcome={recheck ? "unverified" : "failed"}>
        <strong>{f.method}</strong>
        <span>{f.observation}</span>
        {recheck ? <RecheckResult check={recheck} />
          : <small><time dateTime={f.at}>{formatTime(f.at)}</time> · 再検証の成功または代替確認の根拠を待っています</small>}
        <FailureQuestion failure={f} ask={ask} />
      </li>;
    })}</ul>
  </section>;
}

function VerificationReport({ task }: { task: Task }) {
  const items = task.brief?.verification ?? [];
  const failed = items.filter(v => v.outcome === "failed" &&
    !task.openFailures?.some(f => hasObservedFailure(task, f) && sameFailure(f, v)));
  const gaps = items.filter((v) => currentOutcome(task, v) === "unverified");
  const passed = items.filter((v) => currentOutcome(task, v) === "passed");
  const linked = items.filter((v) => linkedCheck(task, v)).length;
  const stale = items.filter((v) => v.checkId).length - linked;
  if (!items.length) return task.pstackActive && task.status === "running"
    ? <p>pstack 指定 · 実行役からの検証報告待ち</p> : null;
  if (!failed.length && !gaps.length && !passed.length) return null;
  return <section className="verification-report" aria-label="実行役の検証報告">
    {(task.pstackActive || items.length > 1) && <strong>{task.pstackActive ? "pstack 指定 · " : ""}実行役の検証</strong>}
    {verificationConcern(task) && <p>{verificationSummary(task)}</p>}
    {!!task.observedChecks?.length && <p>実行記録と対応する報告 {linked}/{items.length}件</p>}
    {stale > 0 && <p>報告後に実行記録が変わった項目 {stale}件</p>}
    {(failed.length + gaps.length) > 0 && <VerificationList task={task} items={[...failed, ...gaps]} />}
    {passed.length === 1 && <VerificationList task={task} items={passed} />}
    {passed.length > 1 && <details>
      <summary>成功と報告された項目（{passed.length}件）</summary>
      <VerificationList task={task} items={passed} />
    </details>}
  </section>;
}

function OperationIssues({ task, ask }: { task: Task; ask?: (text: string) => void }) {
  if (!operationConcern(task)) return null;
  return <section className="brief-check" aria-label="再確認が必要な操作">
    <strong>失敗・取消の影響を確認するまで完了保留</strong>
    {task.operationIssues?.map(issue => {
      const outcome = issue.outcome === "tool_failed" ? "失敗" : "取消";
      const at = formatTime(issue.at);
      return <div key={issue.id}>
        <MessageText text={`${at} · ${outcome} · ${issue.label || "操作名なし"}`} />
        {ask && <button type="button" className="link-btn" onClick={() => ask(
          `${at}に${outcome}の通知が届いた操作（記録名 ${JSON.stringify(issue.label)}）について、成果への影響、確認済みの根拠と残る対応を返信してください。確認のために操作を繰り返す必要はありません。`
        )}>影響を尋ねる文を下書きに入れる</button>}
      </div>;
    })}
  </section>;
}

function ResolutionHistory({ events, ask }: { events: TaskEvent[]; ask?: (text: string) => void }) {
  const resolutions = events.filter(e => e.kind === "failure_resolved").reverse().slice(0, 5);
  if (!resolutions.length) return null;
  return <details className="guide-history">
    <summary>検証失敗の解決報告 · 直近{resolutions.length}件</summary>
    {resolutions.map(e => <article className="previous-answer" key={e.id}>
      <strong><time dateTime={e.at}>{formatTime(e.at)}</time> · {e.resolutionKind ? resolutionLabel[e.resolutionKind] : "解決方法の記録なし"}</strong>
      <MessageText text={e.text} />
      {ask && <button className="link-btn" type="button" onClick={() => ask(
        `${formatTime(e.at)}の解決報告「${e.text}」について、判断の根拠と、その後の変更による影響が残っていないかを返信してください。追加の操作や再実行は不要です。`
      )}>解決の根拠を尋ねる文を下書きに入れる</button>}
    </article>)}
  </details>;
}

function ResolutionPreview({ task }: { task: Task }) {
  const r = task.resolutionSummary;
  if (!r) return null;
  return <section className="verification-report" aria-label="検証失敗への対応">
    <strong>{resolutionSummary(task)}</strong>
    <p>直近の対応 · {resolutionLabel[r.kind]}</p>
    <MessageText text={r.latest} />
  </section>;
}

function ActiveOperations({ task, ask }: { task: Task; ask?: (text: string) => void }) {
  const ops = task.activeOperations;
  if (task.status !== "running" || !ops?.length) return null;
  const long = ops.filter(op => op.longRunning).length;
  if (ops.length === 1 && !long && !task.quietSince) return null;
  return <details className="guide-history live-operations">
    <summary>終了未確認の操作 · {ops.length}件{long > 0 && `（10分以上 ${long}件）`}</summary>
    <small>開始が古い順です。終了通知を待っている間も処理が進んでいる場合があります。</small>
    <ol>
      {ops.map((op, index) => {
        const at = formatTime(op.startedAt);
        return <li key={`${op.startedAt}-${index}`}>
          <time dateTime={op.startedAt} className="num">{at} 開始</time>
          {op.longRunning && <strong> · 10分以上</strong>}
          <MessageText text={op.label || "操作名なし"} />
          {ask && <button type="button" className="link-btn" aria-label={`${index + 1}件目の操作について下書き`}
            onClick={() => ask(`${at}開始の操作（記録名 ${JSON.stringify(op.label)}）について、作業を中断せず、次に報告できる時点で進捗や待ちの理由、終了済みなら結果を返信してください。確認のための再実行は不要です。`)}>
            この操作について下書き
          </button>}
        </li>;
      })}
    </ol>
  </details>;
}

function ResumeReport({ task }: Pick<Props, "task">) {
  const report = task.resumeReport;
  if (!report || task.status !== "running" || task.executor !== "background") return null;
  return <details className="guide-history">
    <summary>再開前の報告 · <time dateTime={report.at}>{formatTime(report.at)}</time></summary>
    {report.line && <MessageText text={report.line} />}
    {report.evidence && <MessageText text={`当時の根拠 · ${report.evidence}`} />}
    {report.nextStep && <MessageText text={`予定していた作業 · ${report.nextStep}`} />}
    {report.playbooks.length > 0 && <p>前回取得した手順 · {report.playbooks.map(name => name.replace(/^playbook-/, "")).join("、")}</p>}
    <small>再開時の参考情報です。今回の検証結果には含めません。</small>
  </details>;
}

export function BriefFacts({ task, approval }: Pick<Props, "task" | "approval">) {
  const brief = task.brief;
  const finding = approval || brief?.handoff ? undefined : currentFinding(task);
  const named = finding && [task.title, task.status === "needs_you" ? task.needs : task.statusLine]
    .some(text => text?.includes(finding.candidate));
  const original = finding && finding.evidence !== brief?.evidence;
  if ((!finding || (named && !original)) && !brief?.evidence && !brief?.nextStep && !brief?.handoff) return null;
  return (
    <dl className="brief-facts" aria-label={brief?.handoff ? "推進役の引き継ぎ" : "実行役の報告"}>
      {finding && !named && <>
        <dt>{finding.selected ? "改善対象" : "見送り"}</dt>
        <dd className="finding-name" key={finding.id}>{finding.candidate}</dd>
      </>}
      {brief?.evidence && <><dt>{completionFile(task) ? "実行役の説明" : "根拠"}</dt><dd><MessageText key={brief.evidence} text={brief.evidence} /></dd></>}
      {brief?.nextStep && <><dt>次の作業</dt><dd><MessageText key={brief.nextStep} text={brief.nextStep} /></dd></>}
      {brief?.handoff && <><dt>推進役から</dt><dd className="num"><time dateTime={brief.reportedAt}>{formatTime(brief.reportedAt)}</time></dd></>}
      {original && <dd className="finding-origin">
        <details key={finding.id}><summary>この案を選んだ理由</summary><p>{finding.evidence}</p></details>
      </dd>}
    </dl>
  );
}

export function PhaseCheck({ task, row, approval }: Pick<Props, "task" | "row" | "approval">) {
  // マージ前の確認事項は詳細の見出しで示す。終了・手動判定後は過去の確認を求めない。
  if (!approval && task.status === "done" && row?.gate?.id === task.id && (row.review === "mergeable" || row.review === "shipped")) return null;
  const active = row?.gate?.id === task.id ? row.cells.find(c => c.verifier === "reviewer")
    : row?.task.id === task.id ? row.cells.find((c) => c.state === "active") : undefined;
  const issues = active?.items.filter(i => !i.check?.stale && (i.status === "human" || i.status === "ng"))
    .sort((a, b) => Number(b.status === "human") - Number(a.status === "human")) ?? [];
  if (task.status === "running" && task.lastAnsweredAt && !issues.length && !active?.stale && !active?.ok) return null;
  const coveredByChoices = !approval && task.status === "needs_you" && !!task.brief?.choices.length && !active?.stale
    && !active?.items.some(item => item.status === "ng" || item.check?.stale);
  if (!active || coveredByChoices || !active.items.length || (approval && !active.stale && !issues.length)) return null;
  return (
    <div className="brief-check">
      <strong>{active.label} · {active.stale ? "再確認待ち" : `要件 ${active.ok}/${active.items.length} 件達成`}</strong>
      {!active.stale && issues.map(issue => <p key={issue.id}>
        {issue.status === "human" ? "要判断" : "未達"} · {issue.title}
        {issue.check?.evidence && <span>{issue.check.evidence}</span>}
        {issue.check?.fix && <span>{issue.status === "human" ? "確認事項" : "対応案"} · {issue.check.fix}</span>}
      </p>)}
    </div>
  );
}

function useWorkerQuestion(task: Task, busy: boolean, canReply: boolean, panel: React.RefObject<HTMLElement | null>) {
  const { draft, setText } = useReplyDraft(task);
  if (!canReply || task.status !== "running" || task.executor !== "background" ||
    draft.text || draft.target || draft.sending || busy) return;
  return (text: string) => {
    setText(text);
    panel.current?.closest(".drawer")?.querySelector<HTMLTextAreaElement>("textarea[data-jump=reply]")?.focus();
  };
}

/** 重要な失敗は先頭に、それ以外は本文の後に置く。どちらも同じ一か所から開く。 */
export function CheckDetails({ task, events, busy, canReply, concern }: Pick<Props, "task" | "events" | "busy"> & {
  canReply: boolean; concern: string | null;
}) {
  const panel = useRef<HTMLElement>(null);
  const [open, setOpen] = useState(false);
  const ask = useWorkerQuestion(task, busy, canReply, panel);
  const id = useId();
  const summary = verificationSummary(task);
  const observed = task.observedChecks?.filter(c => !c.failed && !c.outdated && !c.carried && c.exitCode === 0).length ?? 0;
  const label = summary ? "検証 · " + summary
    : observed ? `検証コマンド · ${observed}件正常終了`
    : task.pstackActive ? "検証と pstack の手順" : "検証の記録";
  const reviews = events.filter(e => e.kind === "operation_issue" || e.kind === "operation_reconciled").slice(-10);
  const recoveries = events.filter(e => e.kind === "check_recovered").reverse().slice(0, 5);
  return (
    <section ref={panel} className="check-details" role="group" aria-label="検証と手順">
      <button type="button" className={concern ? "drawer-concern" : "check-toggle"}
        aria-expanded={open} aria-controls={id} onClick={() => setOpen(value => !value)}>
        {concern && <TriangleAlert size={14} aria-hidden="true" />}
        <span>{open && concern ? "検証の記録" : concern ?? label}</span>
        <ChevronDown size={14} className="check-chevron" aria-hidden="true" />
      </button>
      <div id={id} hidden={!open} className="check-body">
        {open && <>
          <OperationIssues task={task} ask={ask} />
          <ObservedChecks task={task} ask={ask} />
          <OpenFailures task={task} ask={ask} />
          <ResolutionPreview task={task} />
          <VerificationReport task={task} />
          {ask && concern && !operationConcern(task) && !task.openFailures?.length &&
            <button type="button" className="link-btn" onClick={() => ask?.(
              `「${concern}」について、現在の検証結果と成果への影響、未確認の点を分けて返信してください。追加の操作は不要です。`
            )}>検証状況を尋ねる文を下書きに入れる</button>}
          <VerificationHistory task={task} events={events} ask={ask} />
          {reviews.length > 0 && <details className="guide-history">
            <summary>操作の再確認履歴 · 直近{reviews.length}件</summary>
            {reviews.map(e => <p key={e.id}><time dateTime={e.at}>{formatTime(e.at)}</time> · {eventLabel(e.kind)}{e.text}</p>)}
          </details>}
          <ResolutionHistory events={events} ask={ask} />
          {recoveries.length > 0 && <details className="guide-history">
            <summary>検証失敗後の正常終了 · 直近{recoveries.length}件</summary>
            {recoveries.map(e => <p key={e.id}><time dateTime={e.at}>{formatTime(e.at)}</time> · {e.text}</p>)}
          </details>}
          {task.pstackActive && <GuideHistory events={events} task={task} />}
        </>}
      </div>
    </section>
  );
}

export function DeliveryIssues({ task, events, pstack, busy, focusReply, acknowledge }:
  Pick<Props, "task" | "events" | "busy" | "focusReply"> & {
    pstack: boolean; acknowledge(eventId: number): Promise<boolean>;
  }) {
  const { edit } = useInstructionEdit(task.id);
  const canRestore = !!focusReply && !(edit && task.status === "running");
  const uncertain = events.filter(e => e.kind === "uncertain_instruction" && (task.uncertainInstructions?.includes(e.id) ?? true));
  const missed = events.filter(e => e.kind === "missed_instruction" && (task.missedInstructions?.includes(e.id) ?? true));
  const { draft, setText, releaseSource } = useReplyDraft(task);
  if (!missed.length && !uncertain.length) return null;
  return (
    <section className="delivery-issues" aria-label="指示の送信を確認">
      {uncertain.length > 0 && <p role="status">実行役の受信を確認できませんでした。重複を避けるため自動再送はしません。</p>}
      {[...uncertain, ...missed].map(item => (
        <article key={item.id}>
          <strong>{item.isApprovalFeedback
            ? item.kind === "missed_instruction" ? "却下済み · 理由は未送信" : "却下済み · 理由の受信は未確認"
            : item.kind === "missed_instruction" ? "未送信" : "受信未確認"} · {formatTime(item.at)}</strong>
          {draft.restoredFrom === item.id && canRestore
            ? <details className="original-instruction">
                <summary>元の指示</summary>
                <InstructionText event={item} queued />
              </details>
            : <InstructionText event={item} queued />}
          {canRestore && !draft.quote && !item.isApprovalFeedback && item.kind === "missed_instruction" && !draft.text && !draft.target &&
            <button type="button" className="btn btn-s btn-primary" disabled={busy || draft.sending}
              onClick={() => {
                setText(item.text, pstack && task.pstackActive ? item.requestedGuide : undefined, { restoredFrom:item.id });
                focusReply?.();
              }}>未送信の文を使う</button>}
          <button type="button" className="link-btn" disabled={busy || draft.sending} onClick={async () => {
            if (await acknowledge(item.id)) releaseSource(item.id);
          }}>確認済みにする</button>
        </article>
      ))}
    </section>
  );
}

function completedInstruction(task: Task, events: TaskEvent[]) {
  const proof = completionFile(task);
  return proof && events.find(e => e.id === proof.id && e.taskId === task.id &&
    e.kind === "instruction" && e.isApprovalFeedback && e.feedbackSent);
}

export function FileOutcome({task, events, busy, onReview, onRecheck, drafting, sending}: Pick<Props, "task" | "events" | "busy"> & {
  onReview(): void;
  onRecheck?: () => void;
  drafting: boolean;
  sending?: boolean;
}) {
  const proof = completionFile(task);
  if (!proof) return null;
  const instruction = completedInstruction(task, events);
  const comparison = proof.comparison === "same" ? "却下時と完了報告時の内容が一致"
    : proof.comparison === "changed" ? "編集を却下した後、ファイルが変わりました" : "却下後の変更は未確認";
  const basis = proof.basis;
  const read = basis?.rechecked ? "再読" : "参照";
  const match = basis && {
    denial: `実行役が${read}したのは却下時の版（全文一致）`,
    report: proof.comparison === "changed"
      ? `実行役が変更後の版を${read}（完了時と全文一致）`
      : `実行役が${read}した全文は完了時と一致`,
    both: `実行役が${read}した全文は両時点と一致`,
    neither: `実行役が${read}した全文はどちらの時点とも不一致`,
  }[basis.version];
  return (
      <section className="file-outcome" aria-label="ファイルの照合" data-comparison={proof.comparison} data-conflict={proof.conflict || undefined} data-reviewed={proof.reviewed || undefined}
        data-reference={basis || proof.unresolvedRead ? true : undefined}>
        <div className="file-result">
          <strong>{proof.unresolvedRead ? proof.label : comparison}</strong>
          <span className="file-locus">
            {(basis || proof.unresolvedRead) && <span className="file-caption">却下時 → 完了時</span>}
            <bdi dir="ltr">{proof.fileName}</bdi>
            {proof.comparison === "changed" && proof.firstDifference != null &&
              <span className="file-first">最初の違いは{proof.firstDifference}行目</span>}
            {proof.unresolvedRead && !proof.firstDifference && <span className="file-timing">{proof.comparison === "changed"
              ? "変更あり" : proof.comparison === "same" ? "内容が一致" : "未照合"}</span>}
          </span>
        </div>
        {basis && <div className="file-basis">
          <span className="file-caption">報告の参照行</span>
          <b>{basis.line}行目</b>
          <span>{match}</span>
        </div>}
        {proof.comparison === "changed" && <p className="file-limit">変更者は不明です。比較した本文は保存していません。</p>}
        {instruction && <div className="file-direction">
          <span><time dateTime={instruction.at}>{formatTime(instruction.at)}</time> に却下 · 送信した指示</span>
          <MessageText text={instruction.text} />
        </div>}
        {proof.conflict && (proof.reviewed
          ? <p className="file-limit" role="status">{proof.unresolvedRead ? "未解決のまま確認済み" : "違いを確認済み"}</p>
          : <div className="file-actions">
              {onRecheck && <button type="button" className="btn btn-s btn-primary file-recheck" disabled={busy || sending}
                onClick={onRecheck}>{drafting ? "相談の下書きを開く" : "再確認の依頼を下書き"}</button>}
              <button type="button" className={proof.unresolvedRead ? "link-btn file-review" : "btn btn-s btn-primary file-review"}
                disabled={busy || sending} onClick={onReview}>{proof.unresolvedRead ? "未解決のまま完了に移す" : "確認済みにして完了に移す"}</button>
            </div>)}
      </section>
  );
}

export default function TaskBrief(props: Props) {
  const { task, row, events, busy, send } = props;
  const panel = useRef<HTMLElement>(null);
  // 同じ画面で送達を確認できたときだけ、変化したラベルに視線を戻す。
  const relaying = useRef(new Set<number>());
  useLayoutEffect(() => {
    const previous = relaying.current;
    relaying.current = new Set(events.filter(e => e.isApprovalFeedback &&
      (e.kind === "pending_instruction" || e.kind === "steering_instruction")).map(e => e.id));
    if (!previous.size || window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
    for (const e of events) {
      if (e.taskId !== task.id || !e.isApprovalFeedback || !e.feedbackSent || e.kind !== "instruction" || !previous.has(e.id)) continue;
      const label = panel.current?.querySelector<HTMLElement>(`.from-user[data-instruction-id="${e.id}"] > span`);
      label?.animate?.([{ color:"var(--fg-strong)" }, { color:"var(--fg-strong)", offset:0.32 }, {}],
        { duration:650, easing:"ease-out", id:"feedback-sent" });
    }
  }, [events, task.id]);
  const { next, button, placeholder } = guidance(props);
  const history = events.filter((e) => labels[e.kind] || (e.kind === "note" && e.text.startsWith("自分:")) ||
    ["progress", "error", "handoff", "retry", "push", "unblock", "status", "result"].includes(e.kind));
  const latest = history[history.length - 1];
  const instruction = !props.approval && completedInstruction(task, events);
  const conversation = history.filter(e => e !== instruction && (e.kind === "worker_reply" || e.kind === "instruction" ||
    e.kind === "note" || e.kind === "withdrawn_instruction"));
  // 既読にした直後も、読んでいた質問と回答を同じ位置に残す。
  const [readRange, setReadRange] = useState<Task["unreadReplies"]>();
  const highlight = task.unreadReplies ?? readRange;
  const pause = !props.approval && !props.handled && providerPause(task);
  const once = scheduledResume(task);
  const decision = !props.approval && (pause || once || task.retryAt || task.status === "running") ? task.latestDecision : undefined;
  // 通常の履歴取得範囲を外れた回答も、同じイベントIDで一度だけ表示する。
  if (decision && !conversation.some(e => e.id === decision.answerId)) {
    conversation.push({ id: decision.answerId, taskId: task.id, kind: "note", at: decision.at,
      text: "自分: " + decision.answer, answeredQuestion: decision.question });
    conversation.sort((a, b) => a.id - b.id);
  }
  const answering = task.status === "needs_you" && !pause && !once && !props.approval && !props.handled;
  const threadFirst = !answering && (!!highlight || !!pause || !!once || !!decision || task.status === "running");
  const { edit } = useInstructionEdit(task.id);
  const editing = !!edit && task.status === "running";
  const canQuote = !editing && !!button && task.status === "running" && !props.approval && !props.handled;
  const thread = conversation.length > 0 && <Conversation decision={decision} canQuote={canQuote} messages={conversation} task={task} highlight={highlight}
    readReplies={(through) => { setReadRange(task.unreadReplies); props.readReplies(through); }} busy={busy} />;
  const { draft } = useReplyDraft(task);
  const [manual, setManual] = useState<string>();
  const queued = task.queued && props.autopilot && task.status !== "needs_you";
  const offerManual = (props.handled || queued) && manual !== task.updatedAt && !draft.text && !draft.workspace && !draft.target && !draft.sending;
  const reply = button && (!props.workspace?.missing || task.status === "running" || draft.text) && (!editing || draft.target) && (offerManual
    ? <button type="button" className="link-btn" onClick={() => setManual(task.updatedAt)}>
        {task.status === "needs_you" ? "自分で回答する" : task.status === "todo" ? "順番を待たずに開始する" : "自分で再開する"}
      </button>
    : <TaskReply workspace={props.workspace} scheduleResume={props.scheduleResume} task={task} events={events} pstackClient={props.pstackClient} placeholder={placeholder} delivery={placeholder && next} button={button} busy={busy}
        send={async (message, step, guide, origin) => {
          const ok = await send(message, step, guide, origin);
          if (ok && origin?.quotedReplyId != null && includesReply(task.unreadReplies, origin.quotedReplyId))
            setReadRange(task.unreadReplies);
          return ok;
        }} />);
  const ask = useWorkerQuestion(task, busy, !!button && !editing, panel);
  const failure = task.retryAt && [...history].reverse().find((e) => e.kind === "error");
  const watch = task.status === "blocked" && task.watch && /^https:\/\/github\.com\//.test(task.watch.url) ? task.watch : null;
  const evidence = watchEvidence(task);
  const summary = latest?.text.replace(/^(要対応|ブロック|停止): /, "");
  const show = latest && !(latest.kind === "error" && (once || providerPause(task) || task.status === "running" && task.statusLine && latest.at < task.updatedAt)) && task.status !== "done" && task.status !== "dropped"
    && ![task.statusLine, task.needs, task.result, task.blocker].some((value) => value === latest.text || value === summary)
    && ((task.status !== "needs_you" && task.status !== "todo") || latest.kind === "error")
    && !labels[latest.kind] && latest.kind !== "note"
    && !(task.retryAt && (latest.kind === "retry" || latest === failure));
  return (
    <section ref={panel} className="task-brief" aria-label="状況と次の一手">
      {!props.approval && task.status === "running" && task.quietSince &&
        <p className="brief-event" role="status"><strong>10分以上、実行役の更新なし</strong>
          {" · 最終更新 "}<time dateTime={task.quietSince}>{formatTime(task.quietSince)}</time>
          {task.activity || task.activeOperations?.length ? " · 処理中の可能性あり" : " · 終了待ちの操作なし"}</p>}
      {threadFirst && thread}
      <WorkerPlan task={task} events={events} busy={busy} focusReply={editing ? undefined : props.focusReply} />
      {!props.approval && <ActiveOperations task={task} ask={ask} />}
      {!offerManual && <BriefFacts task={task} approval={props.approval} />}
      {task.status === "done" && !!task.reconciledOperations?.length &&
        <details className="guide-history">
          <summary>失敗・取消後に実行役が再確認した操作 {task.reconciledOperations.length}件</summary>
          <small>結果の照合中または完了報告後に失敗や取消の通知が届きました。実行役は成果への影響を確認し、根拠を添えて再報告しました。</small>
          <ul>{task.reconciledOperations.map((label, i) => <li key={i}><MessageText text={label || "操作名なし"} /></li>)}</ul>
        </details>}
      {task.status === "done" && !!task.reviewedOperations?.length &&
        <details className="guide-history">
          <summary>終了通知なし · 実行役が結果を確認した操作 {task.reviewedOperations.length}件</summary>
          <small>完了報告の時点で終了通知は届いていませんでした。実行役が報告した根拠をもとに完了を受け付けました。</small>
          <ul>{task.reviewedOperations.map((label, i) => <li key={i}><MessageText text={label || "操作名なし"} /></li>)}</ul>
        </details>}
      {!props.approval && <PhaseCheck task={task} row={row} approval={false} />}
      {failure && !(task.blocker === "実行役の5時間枠を使い切りました" && task.statusLine === "実行役の利用制限で停止") &&
        <p className="brief-event">前回のエラー · {failure.text}</p>}
      {show && (!task.statusLine || latest.kind === "error" || (task.status === "running" && !task.brief && latest.kind === "progress")) && <p className="brief-event"><time>{formatTime(latest.at)}</time> {eventLabel(latest.kind) || "直近の記録 · "}{latest.text}</p>}
      <InstructionQueue task={task} events={history} busy={busy} withdraw={props.withdraw} revise={props.revise} />
      {!props.guidanceAbove && next && !placeholder && (props.waitReason || !(button && task.status === "needs_you")) && <p>{next}</p>}
      {watch && <div className="brief-watch">
        {evidence && <p>{evidence}</p>}
        <button className="link-btn" type="button" onClick={() => props.openWatch(watch.url)}>
          監視対象を開く · {watch.url.replace("https://github.com/", "").replace(/\/(pull|issues)\//, "#")}
        </button>
      </div>}
      {reply}
      <ResumeReport task={task} />
      <ReviewedAnswers events={events} ask={ask} />
      {!threadFirst && thread}
      <LastPlan task={task} />
    </section>
  );
}

function QuotedReply({ label, text }: { label: string; text: string }) {
  return <details className="quoted-reply">
    <summary>{label} の返答に返信</summary>
    <p>{text}</p>
  </details>;
}

function InstructionText({ event, queued }: { event: TaskEvent; queued?: boolean }) {
  if (event.isApprovalFeedback) return <MessageText text={event.text} />;
  const { text, quote, guide } = instructionParts(event);
  if (!quote && !(guide && queued)) return <MessageText text={text} />;
  return <section className="instruction-body">
    <MessageText text={text} />
    {queued && guide && <small>pstack · {guide}</small>}
    {quote && <QuotedReply {...quote} />}
  </section>;
}

function InstructionQueue({ task, events, busy, withdraw, revise }: Pick<Props, "task" | "events" | "busy" | "withdraw" | "revise">) {
  const history = task.instructionQueue ? events.filter(e => task.instructionQueue!.some(q =>
    q.id === e.id && q.kind === e.kind && (q.revision ?? 0) === (e.revision ?? 0))) : events;
  const { edit, change, save } = useInstructionEdit(task.id);
  const current = edit && history.find(e => e.id === edit.id && e.kind === edit.kind && e.revision === edit.revision);
  const revised = edit && withGuide(edit.text.trim(), edit.guide) + (edit.quote?.source ?? "");
  const duplicate = current && revised && revised !== edit?.original && duplicateQuestion(task,events,revised,current.id);
  const recipient = task.sessionId?.startsWith("opencode:") ? "OpenCode" : "Codex";
  const sending = history.filter((e) => e.kind === "steering_instruction" || e.kind === "launching_instruction");
  const pending = history.filter((e) => e.kind === "pending_instruction" || e.kind === "retry_instruction");
  const onlyFeedback = pending.length === 1 && pending[0].isApprovalFeedback;
  return (
    <>
      {sending.map((item) => <div className="brief-pending" key={item.id} data-instruction-id={item.id} data-feedback={item.isApprovalFeedback || undefined} tabIndex={-1}>
        <p role="status">{item.isApprovalFeedback ? "却下済み · 指示を送信中"
          : item.kind === "launching_instruction" ? "再開処理中 · 取り消し不可" : recipient + " に送信中"}</p>
        <InstructionText event={item} queued />
      </div>)}
      {pending.length > 0 && <div className="brief-pending" data-feedback={onlyFeedback || undefined}>
        {onlyFeedback ? <p role="status">却下済み · 指示は送信待ち</p>
          : (!current || pending.length > 1) && <p role="status">{pending.every(item => item.kind === "retry_instruction") ? "再開時に送信" : "送信待ち"} {pending.length} 件</p>}
        {pending.filter(item => item !== current).map((item) => <div key={item.id} data-instruction-id={item.id} tabIndex={-1}>
          {item.isApprovalFeedback && !onlyFeedback
            ? <div className="instruction-body"><small>却下済み · 指示は送信待ち</small><InstructionText event={item} queued /></div>
            : <InstructionText event={item} queued />}
          {item.revision != null && !edit && <button className="link-btn" type="button" disabled={busy}
            onClick={() => change({ id: item.id, revision: item.revision!, kind: item.kind,
              original: item.text, ...instructionParts(item), saving: false })}>編集</button>}
          <button className="link-btn" type="button" disabled={busy || edit?.id === item.id}
            onClick={() => void withdraw(item.id, item.revision)}>
            {item.isApprovalFeedback ? "指示の送信を取り消す" : item.kind === "retry_instruction" ? "再開時の送信を取り消す" : "取り消す"}
          </button>
        </div>)}
      </div>}
      {edit && <section className="instruction-edit" aria-label="指示の編集" data-instruction-id={current?.id} tabIndex={-1}>
        <strong>{edit.kind === "retry_instruction" ? "再開時の指示を編集" : "送信待ちの指示を編集"}</strong>
        <p>{current ? "更新前に送信が始まると、元の文が届きます。"
          : "指示の内容か送信状況が変わりました。編集は反映されていません。文面をコピーできます。"}</p>
        <textarea aria-label="編集する指示" autoFocus rows={2}
          onFocus={e => e.currentTarget.closest(".instruction-edit")?.scrollIntoView?.({ block:"nearest" })} maxLength={4000} disabled={busy || edit.saving} readOnly={!current}
          value={edit.text} onChange={e => change({ ...edit, text: e.target.value })} />
        {edit.quote && <section className="reply-quote">
          {current && <button type="button" className="link-btn" disabled={edit.saving} onClick={() => change({...edit, quote:undefined})}>引用を外す</button>}
          <QuotedReply {...edit.quote} />
        </section>}
        {edit.guide && <p>pstack · {edit.guide} {current &&
          <button type="button" className="link-btn" disabled={edit.saving} onClick={() => change({...edit, guide:undefined})}>手順指定を解除</button>}</p>}
        {revised && revised.length > 4000 && <p role="alert">引用・手順を含め4000文字以内にしてください。</p>}
        {duplicate && <p role="status">{duplicate}</p>}
        <div className="reply-actions">
          <button className="link-btn" type="button" disabled={edit.saving} onClick={() => change()}>編集を破棄</button>
          <button className="btn btn-s btn-primary" type="button"
            disabled={busy || !!duplicate || edit.saving || !current || !edit.text.trim() || !revised || revised.length > 4000 || revised === edit.original}
            onClick={() => revised && save(d => revise(d.id, d.revision, d.kind, revised))}>指示を更新</button>
        </div>
      </section>}
    </>
  );
}

export function MessageText({ text, className, source }: { text: string; className?: string; source?: number }) {
  const [open, setOpen] = useState(false);
  const lines = text.split("\n");
  const limit = className ? 100 : 160;
  if (text.length <= limit && lines.length <= 4) return <p data-quote-source={source} className={className}>{text}</p>;
  const preview = Array.from(text.trim().split("\n").slice(0, 3).join(" ")).slice(0, Math.min(100, limit - 24)).join("");
  return (
    <details className="brief-long" open={open} onToggle={event => setOpen(event.currentTarget.open)}>
      {/* toggle 通知は次の描画より後になることがある。複数行の要約を閉じるのと本文を開くのを同じ描画にする。 */}
      <summary onClick={event => { event.preventDefault(); setOpen(value => !value); }}>
        {open ? <small>折りたたむ</small>
        : <span className={className}>{preview}… <small>全文を読む</small></span>}</summary>
      <p data-quote-source={source}>{text}</p>
    </details>
  );
}

function ReviewedAnswers({ events, ask }: { events: TaskEvent[]; ask?: (text: string) => void }) {
  const links = events.flatMap(e => e.kind === "answer_continued" && e.reviewedAnswer
    ? [{ event: e, used: e.reviewedAnswer }] : []).reverse();
  if (!links.length) return null;
  return <details className="guide-history reviewed-answers">
    <summary>過去の回答で続行した理由 · 直近{links.length}件</summary>
    {links.map(({ event, used }) => {
      const prompt = `「${used.question}」について、${formatTime(event.at)}に過去の回答を使って続行した判断を、最新の指示と条件に照らして再確認してください。影響する作業と判断の根拠を返信してください。追加の変更や外部送信は不要です。`;
      return <article key={event.id} className="previous-answer">
        <strong>実行役が続行 · <time dateTime={event.at}>{formatTime(event.at)}</time></strong>
        <MessageText text={`続行理由 · ${used.reason}`} />
        <MessageText text={`質問 · ${used.question}`} />
        <strong>参照した回答 · <time dateTime={used.at}>{formatTime(used.at)}</time></strong>
        {used.superseded && <p>この後、同じ質問に新しい回答があります。</p>}
        <MessageText text={used.answer} />
        {used.report && (used.report.evidence || used.report.nextStep || used.report.choices.length > 0) &&
          <details className="answer-change">
            <summary>回答時の判断材料</summary>
            {used.report.evidence && <MessageText text={`根拠 · ${used.report.evidence}`} />}
            {used.report.nextStep && <MessageText text={`次の一手 · ${used.report.nextStep}`} />}
            {used.report.choices.map((choice, index) => <MessageText key={index}
              text={`${index + 1}. ${choice.label}${choice.recommended ? "（当時の推奨）" : ""} · ${choice.consequence}`} />)}
          </details>}
        {ask && prompt.length <= 4000 &&
          <button type="button" className="link-btn" onClick={() => ask(prompt)}>この判断の再確認を下書きに入れる</button>}
      </article>;
    })}
  </details>;
}

function PreviousContext({ task }: { task: Task }) {
  const prior = task.previousContext?.report;
  const current = task.brief;
  if (!prior || !current) return <p>前回と今回の報告を比較できません。回答前に条件を確認してください。</p>;
  const choices = (items: DecisionChoice[]) => items.map(({ label, consequence, recommended }) =>
    [label, consequence, recommended]);
  const fields = [
    prior.evidence !== current.evidence && "根拠",
    prior.nextStep !== current.nextStep && "次の行動",
    JSON.stringify(choices(prior.choices)) !== JSON.stringify(choices(current.choices)) && "選択肢",
  ].filter(Boolean);
  if (!fields.length) return <p>根拠・次の行動・選択肢の記載は前回と同じです。</p>;
  return <details className="answer-change">
    <summary>前回から変更あり · {fields.join("、")}</summary>
    {fields.includes("根拠") && <MessageText text={`前回の根拠 · ${prior.evidence || "記載なし"}`} />}
    {fields.includes("次の行動") && <MessageText text={`前回の次の行動 · ${prior.nextStep || "記載なし"}`} />}
    {fields.includes("選択肢") && <>
      <strong>前回の選択肢</strong>
      {prior.choices.length === 0 && <p>記載なし</p>}
      {prior.choices.map((item) => <MessageText key={item.label}
        text={`${item.label}${item.recommended ? "（推奨）" : ""} · ${item.consequence}`} />)}
    </>}
  </details>;
}

function QuestionGuide({ event }: { event: TaskEvent }) {
  if (event.kind !== "instruction" || !event.requestedGuide) return null;
  const received = event.guideEventId != null && event.guideAt
    ? { before: event.guideEventId < event.id, at: event.guideAt } : null;
  const missing = !!event.replyEventId && !received;
  return <small className="question-guide" data-missing={missing}>
    pstack · {event.requestedGuide} · {received
      ? <>{received.before ? "質問前に取得済み" : "返信前に取得"}<time dateTime={received.at}>{formatTime(received.at)}</time></>
      : missing ? "返信時の取得記録なし" : "手順を指定"}
  </small>;
}

function ReplyProgress({ task, event }: { task: Task; event: TaskEvent }) {
  const update = event.replyProgress;
  const pending = task.pendingProgress?.[event.id];
  if (pending != null && pending !== update?.id) return <small>最新の途中経過を確認中</small>;
  if (!update) return null;
  const content = <MessageText text={update.text} />;
  const at = <time dateTime={update.at}>{formatTime(update.at)}</time>;
  return event.awaitingReply
    ? <div className="reply-progress"><strong>実行役 · 途中経過</strong> {at}{content}</div>
    : <details className="reply-progress"><summary>回答前の途中経過 {at}</summary>{content}</details>;
}

function includesReply(range: Task["unreadReplies"], id: number) {
  return !!range && (range.ids ? range.ids.includes(id) : id >= range.firstId && id <= range.lastId);
}

export function hasUnreadRange(task: Task, events: TaskEvent[]) {
  const unread = task.unreadReplies;
  if (!unread) return true;
  const ids = new Set(events.filter(e => e.taskId === task.id && e.kind === "worker_reply"
    && includesReply(unread, e.id)).map(e => e.id));
  return ids.size === unread.count && ids.has(unread.firstId) && ids.has(unread.lastId);
}

function DecisionRecord({ decision }: { decision: NonNullable<Task["latestDecision"]> }) {
  const { answer, question, at, receivedAt, firstReportAt, previousReport: report } = decision;
  const [expanded, setExpanded] = useState(false);
  const selected = report && numberedChoice(answer, report.choices);
  return <div className="decision-record" role="group" aria-label="直近の回答と受信状況">
    <div className="decision-receipt">
      <span>自分の回答<time dateTime={at}>{formatTime(at)}</time></span>
      <span>{receivedAt ? <>実行役が受信<time dateTime={receivedAt}>{formatTime(receivedAt)}</time></>
        : firstReportAt ? "報告あり · 回答の受信未確認" : "受信未確認 · 回答後の報告なし"}</span>
    </div>
    {report && selected != null ? <p className="decision-answer">
      <span>{answer}</span>
      {!expanded && <strong className="decision-match">{report.choices[selected].label}</strong>}
    </p> : <MessageText text={answer} />}
    <div className="decision-question"><MessageText text={question} /></div>
    {report && (!!report.choices.length || report.evidence || report.nextStep) &&
    <details open={expanded} onToggle={event => setExpanded(event.currentTarget.open)}>
      <summary onClick={event => { event.preventDefault(); setExpanded(value => !value); }}>
        {report.choices.length ? "回答時の選択肢" : "回答時の状況"}
      </summary>
      {!!report.choices.length && <ol>{report.choices.map(({label,consequence}, i) =>
        <li key={i} data-selected={i === selected || undefined}><b>{label}</b>{consequence && " · " + consequence}</li>)}</ol>}
      {report.evidence && <MessageText text={report.evidence} />}
      {report.nextStep && <MessageText text={report.nextStep} />}
    </details>}
  </div>;
}

function Conversation({ decision, messages, task, busy, readReplies, highlight, canQuote }: Pick<Props, "task" | "busy" | "readReplies"> & { decision?: Task["latestDecision"]; messages: TaskEvent[]; highlight: Task["unreadReplies"]; canQuote: boolean }) {
  const { draft, stale, setQuote } = useReplyDraft(task);
  const root = useRef<HTMLElement>(null);
  const picked = useSelectedText(root, canQuote && !busy && !draft.sending && !stale);
  const source = picked && messages.find(e => e.kind === "worker_reply" && String(e.id) === picked.source && e.text.includes(picked.text));
  const reply = (event: TaskEvent, excerpt?: string) => {
    const input = root.current?.closest(".task-brief")?.querySelector<HTMLTextAreaElement>("[data-jump=reply]");
    setQuote(!excerpt && draft.quote?.id === event.id ? undefined : event, excerpt);
    input?.focus({preventScroll:true});
    requestAnimationFrame(() => input?.form?.querySelector(".reply-actions")?.scrollIntoView?.({block:"nearest"}));
  };
  const running = task.status === "running";
  const unread = task.unreadReplies;
  const inRange = (id: number) => includesReply(highlight, id);
  const isUnread = (id: number) => includesReply(unread, id);
  const loaded = unread && hasUnreadRange(task, messages);
  const last = messages[messages.length - 1];
  const [expanded, setExpanded] = useState(false);
  const question = task.status === "needs_you" && !task.previousAnswer ? task.needs?.trim() : null;
  const previous = question ? [...messages].reverse().find((e) => !e.laterAnswerId && e.answeredQuestion === question) : undefined;
  // 返答が届いた指示は、その返答の直前に一度だけ表示する。返答本体の取得前は指示を残す。
  const replies = new Set(messages.filter(e => e.kind === "worker_reply").map(e => e.id));
  const questions = new Map<number, TaskEvent[]>();
  const entries: TaskEvent[] = [];
  for (const message of messages) {
    if (message.kind !== "instruction" || message.replyEventId == null || !replies.has(message.replyEventId)) {
      entries.push(message);
      continue;
    }
    const batch = questions.get(message.replyEventId) ?? [];
    batch.push(message);
    questions.set(message.replyEventId, batch);
  }
  const resumed = last?.text === "自分: 続きから再開" && (!last.answeredQuestion || !!limitNotice(last.answeredQuestion));
  const recent = entries.filter(e => (decision && (task.status !== "running" || !decision.firstReportAt) && e.id === decision.answerId) || e === last || e.id === draft.quote?.id || e === previous || e.awaitingReply || e.id === previous?.replyEventId ||
    (e.kind === "worker_reply" && inRange(e.id)) ||
    (e.replyEventId != null && inRange(e.replyEventId)));
  const visible = expanded ? entries : recent.filter(e => !(resumed && e === last && running));
  if (!visible.length && entries.length === 1) return null;
  const label = (e: TaskEvent) => {
    if (e === previous) return "同じ質問への前回の回答";
    if (e.laterAnswerId) return "自分 · 同じ質問に新しい回答あり";
    if (e.answeredQuestion) return limitNotice(e.answeredQuestion) ? "自分" : "自分 · 回答";
    if (e.kind === "worker_reply") return isUnread(e.id) ? "実行役 · 未読" : "実行役";
    if (e.isApprovalFeedback) return <><time dateTime={e.at}>{formatTime(e.at)} に却下</time> · {
      e.kind === "withdrawn_instruction" ? "指示の送信を取り消し" : e.feedbackSent ? "指示を送信済み" : "指示の送信は未確認"
    }</>;
    if (e.kind === "withdrawn_instruction") return "自分 · 取り消し済み";
    if (e.awaitingReply && e.replyProgress) return running ? "自分 · 結果待ち" : "自分 · 最終回答未記録";
    if (e.awaitingReply) return running ? "自分 · 送信済み・返答待ち" : "自分 · 返答未記録";
    return e.replyEventId && !replies.has(e.replyEventId) ? "自分 · 返答あり" : "自分";
  };
  const body = (e: TaskEvent) => decision && e.id === decision.answerId
    ? <DecisionRecord decision={decision} /> : <>
    <span>{label(e)}</span>
    {!e.isApprovalFeedback && <time dateTime={e.at}>{formatTime(e.at)}</time>}
    {canQuote && e.kind === "worker_reply" && <button type="button" className="reply-to"
      aria-label={`この返答に返信 · ${formatTime(e.at)}`} aria-pressed={draft.quote?.id === e.id}
      style={source === e || (draft.quote?.excerpt && draft.quote.id === e.id) ? {visibility:"hidden"} : undefined}
      disabled={busy || draft.sending || stale} onClick={() => reply(e)}><Reply size={14} aria-hidden="true" />{draft.quote?.id === e.id ? "返信先" : "返信"}</button>}
    <QuestionGuide event={e} />
    {e.answeredQuestion && e !== previous && !limitNotice(e.answeredQuestion) && <MessageText text={`質問 · ${e.answeredQuestion}`} />}
    {e.kind === "instruction" || e.kind === "withdrawn_instruction" ? <InstructionText event={e} />
      : e.kind === "worker_reply" && task.status === "done" && task.source !== SOURCE_GATE && e.text === task.result
        ? <span> · 完了報告と同じ内容</span>
      : <MessageText source={e.kind === "worker_reply" ? e.id : undefined} text={e.kind === "note" ? e.text.replace(/^自分:\s*/, "") : e.text} />}
    <ReplyProgress task={task} event={e} />
  </>;
  return (
    <section className="brief-messages" ref={root} aria-label="担当とのやりとり">
      {picked && source && <QuoteAction picked={picked} label="選択箇所に返信" onPick={text => reply(source, text)} />}
      {(entries.length > recent.length || resumed) && <button type="button" className="link-btn" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
        {expanded ? "最新のやりとりに戻す" : `直近のやりとりを表示（${messages.length}件）`}
      </button>}
      {visible.map(e => {
        const batch = questions.get(e.id);
        return <div key={e.id} className={e.kind === "worker_reply" ? "from-worker" : "from-user"}
          data-highlight={e.kind === "worker_reply" && inRange(e.id) || undefined}
          data-instruction-id={e.id} tabIndex={-1}>
          {batch && <div className="reply-targets" role="group" aria-label="返答先の指示">
            {batch.map(q => <div key={q.id} data-instruction-id={q.id} tabIndex={-1}>{body(q)}</div>)}
          </div>}
          {body(e)}
        </div>;
      })}
      {visible.some(e => questions.get(e.id)?.some(q => q.requestedGuide)) && <small>
        取得時刻は Belph が手順を提供した記録です。回答への適用は返信内容で確認してください。
      </small>}
      {unread && loaded && <button type="button" className="link-btn" disabled={busy}
        onClick={() => readReplies(unread.lastId)}>返答 {unread.count}件を既読にする</button>}
    </section>
  );
}

type StepLink = NonNullable<Task["stepMessages"]>[number];

function stepStatus(task: Task, link: StepLink) {
  if (link.replyEventId != null) return "未読の返答";
  if (link.kind === "instruction") return task.pendingProgress?.[link.id] ? "結果待ち" : "返答待ち";
  if (link.kind === "steering_instruction") return "送信中";
  if (link.kind === "launching_instruction") return "再開処理中";
  if (link.kind === "retry_instruction") return "再開時に送信";
  return "送信待ち";
}

function focusMessage(button: HTMLButtonElement, id: number) {
  const target = button.closest(".drawer")?.querySelector<HTMLElement>(`[data-instruction-id="${id}"]`);
  if (!target) return;
  for (let parent = target.closest("details"); parent; parent = parent.parentElement?.closest("details") ?? null)
    parent.open = true;
  target.focus({ preventScroll: true });
  target.scrollIntoView?.({ block: "center", inline: "nearest" });
}

function StepThread({ task, links, events }: Pick<Props, "task" | "events"> & { links: StepLink[] }) {
  if (!links.length) return null;
  const groups = new Map<number, StepLink[]>();
  for (const link of links) {
    const id = link.replyEventId ?? link.id;
    const group = groups.get(id) ?? [];
    group.push(link);
    groups.set(id, group);
  }
  return <div className="step-links">
    {[...groups].map(([id, group]) => {
      const first = group[0];
      const ready = group.every(link => {
        const event = events.find(e => e.taskId === task.id && e.id === link.id && e.kind === link.kind
          && (e.replyEventId ?? null) === link.replyEventId);
        if (!event) return false;
        if (link.kind === "instruction" || !task.instructionQueue) return true;
        return task.instructionQueue.some(q => q.id === link.id && q.kind === link.kind &&
          (q.revision ?? 0) === (event.revision ?? 0));
      });
      if (!ready) return <small key={id}>最新の指示を確認中</small>;
      const target = events.find(e => e.taskId === task.id && e.id === id &&
        (first.replyEventId == null || e.kind === "worker_reply"));
      if (!target) return <small key={id}>最新の返答を確認中</small>;
      // 別の工程への指示も含むまとめ返答では、選んだ工程の指示に焦点を合わせる。
      const shared = first.replyEventId != null && events.some(e => e.taskId === task.id &&
        e.replyEventId === id && !group.some(link => link.id === e.id));
      return <button key={id} type="button" className="link-btn" onClick={e => focusMessage(e.currentTarget, shared ? first.id : id)}>
        {stepStatus(task, first)}{group.length > 1 && `（指示${group.length}件）`}
        {groups.size > 1 && ` · ${formatTime(target.at)}`}
      </button>;
    })}
  </div>;
}

function WorkerPlan({ task, events, busy: pendingAction, focusReply }: Pick<Props, "task" | "busy" | "events" | "focusReply">) {
  const { draft, setTarget } = useReplyDraft(task);
  const { target } = draft;
  const busy = pendingAction || draft.sending;
  const work = workProgress(task);
  if (!work) return null;
  const pending = focusReply && !task.quietSince && !task.brief?.nextStep && work.steps.find(step => step.status === "pending");
  const byStep = new Map<number, StepLink[]>();
  for (const link of task.stepMessages ?? []) {
    if (work.steps[link.index]) {
      const group = byStep.get(link.index) ?? [];
      group.push(link);
      byStep.set(link.index, group);
    }
  }
  const first = task.stepMessages?.find(m => m.replyEventId != null) ?? task.stepMessages?.[0];
  return <details className="worker-steps">
    <summary>
      <strong>実行役の計画 · {work.count}</strong>
      {work.current && work.current !== task.statusLine?.trim() && <span>{task.quietSince || !focusReply ? "最後の計画" : "進行中"} · {work.current}</span>}
      {pending && <span>予定 · {pending.text}</span>}
      {first && work.steps[first.index] && <span className="step-notice">
        {stepStatus(task, first)} · {work.steps[first.index].text}{byStep.size > 1 && ` ほか${byStep.size - 1}項目`}
      </span>}
    </summary>
    <ol>
      {work.steps.map((step, index) => (
        <li key={index} data-state={step.status}>
          <small>{{ pending: "予定", inProgress: "進行中", completed: "完了", cancelled: "取消" }[step.status]}</small>
          <span>{step.text}</span>
          {focusReply && <button type="button" className="link-btn" disabled={busy} aria-label={`${step.text}について指示`}
            aria-pressed={target?.index === index && target.text === step.text && target.status === step.status}
            onClick={() => { setTarget({ index, ...step }); focusReply(); }}>指示</button>}
          <StepThread key={step.text} task={task} links={byStep.get(index) ?? []} events={events} />
        </li>
      ))}
    </ol>
  </details>;
}

function TaskReply({ task, events, button, busy: pending, send, pstackClient, scheduleResume, placeholder, delivery, workspace }: Pick<Props, "workspace" | "scheduleResume" | "task" | "events" | "busy" | "send" | "pstackClient"> & {
  button: string; placeholder?: string; delivery?: string;
}) {
  const choices = task.status === "needs_you" ? task.brief?.choices ?? [] : [];
  const { draft, setText, setTarget, setQuote, setWorkspace, submit, stale, carryOver } = useReplyDraft(task);
  const { target, quote } = draft;
  const excerpt = quote?.text.replace(/\s+/g, " ").trim();
  const quoteText = quote?.excerpt?.replace(/[\r\n]+/g, " ") ??
    (excerpt && Array.from(excerpt).length > 96 ? Array.from(excerpt).slice(0,96).join("") + "…" : excerpt);
  const allowGuide = task.pstackActive && task.status === "running" && task.executor === "background" && pstackClient;
  const busy = pending || draft.sending || !!workspace?.submitted;
  const work = workProgress(task);
  const selected = target && work?.steps[target.index];
  const changed = target && (selected?.text !== target.text || selected.status !== target.status);
  const message = (target ? `「${target.text}」について\n` : "") + withGuide(draft.text.trim(),draft.guide)
    + (quote ? `\n返信先 · 実行役 ${formatTime(quote.at)}（返答 ${quote.id}）「${quoteText}」` : "");
  const samePlace = task.status === "blocked" && task.blocker?.endsWith(STOPPED_SUFFIX) &&
    !!workspace?.bound && !workspace.missing;
  const resume = (!!providerPause(task) || samePlace) && !draft.text.trim() && !target;
  const duplicate = duplicateQuestion(task, events, message);
  const resetAt = resume && !quote && !draft.guide && !stale ? scheduleResume?.at : undefined;
  const timed = resetAt != null;
  const after = timed ? formatTime(new Date(resetAt * 1000).toISOString()) : null;
  const first = workspace?.first && draft.restoredFrom == null && !quote && !target;
  const choice = first && !workspace.bound ? draft.workspace : undefined;
  const outdated = !!first && workspaceChanged(workspace, task, choice);
  const start = first && (!!choice || !message);
  const startLabel = busy ? "開始しています…" : choice ? "専用の作業場所で開始" : workspace?.bound ? "同じ作業場所で開始" : "本文のまま開始";
  const disabled = busy || !!duplicate || stale || (!!draft.guide && !allowGuide) || !!changed
    || (task.status !== "running" && !!workspace?.missing) || (!!samePlace && workspace.loading)
    || (!!first && (workspace.loading || !!workspace.error || outdated))
    || (!start && !resume && !draft.text.trim()) || message.length > 4000;
  const submitLabel = start || (first && workspace.bound) ? startLabel
    : resume ? samePlace ? "同じ場所で再開" : scheduleResume ? "今すぐ再開" : "続きから再開"
    : quote?.excerpt && button === "追加指示を送る" ? "返信する" : button;
  const box = useRef<HTMLTextAreaElement>(null);
  const picker = useGuidePicker(allowGuide || undefined, box, draft, setText, busy || stale);
  const select = (choice: DecisionChoice) => {
    const current = draft.text;
    const previous = choices.find((c) => current === c.label || current.startsWith(c.label + "\n"));
    const rest = previous ? current.slice(previous.label.length).replace(/^\n/, "") : current;
    setText([choice.label, rest].filter(Boolean).join("\n"));
    box.current?.focus({ preventScroll:true });
    box.current?.form?.querySelector(".reply-actions")?.scrollIntoView?.({block:"nearest"});
  };
  return (
    <form className={providerPause(task) ? "resume-form" : undefined} data-schedulable={!!scheduleResume || undefined} onSubmit={async (e) => {
      e.preventDefault();
      if (!disabled && !picker.open) {
        if (start) await submit(() => workspace.start(message, choice ?? null), true);
        else if (resume) await submit(() => send("続きから再開"), true);
        else await submit(() => send(message, target ? JSON.stringify(target) : undefined, draft.guide, {
          restoredFrom: draft.restoredFrom, quotedReplyId: quote?.id,
        }));
      }
    }}>
      {task.status === "running" && task.quietSince && !draft.text && !target && !quote && !duplicateQuestion(task, events, progressQuestion) &&
        <button type="button" className="link-btn" disabled={busy} onClick={() => {
          setText(progressQuestion);
          box.current?.focus();
        }}>進捗を聞く</button>}
      {target && <p className="step-target">
        {changed && <strong role="alert">対象の状況が変わりました。選び直すか、指定を外してください。</strong>}
        指示先 · {target.text} <button type="button" className="link-btn" disabled={busy} onClick={() => setTarget(null)}>指定を外す</button>
      </p>}
      {task.status === "needs_you" && !providerPause(task) && task.previousAnswer && <div className="previous-answer">
        <strong>同じ質問への前回の回答</strong>
        {task.previousContext && <time dateTime={task.previousContext.at}> · {formatTime(task.previousContext.at)}</time>}
        <MessageText text={task.previousAnswer} />
        <PreviousContext task={task} />
        {!draft.text && <button type="button" className="link-btn" disabled={busy} onClick={() => {
          setText(task.previousAnswer ?? "");
          box.current?.focus();
        }}>前回の回答を下書きに使う</button>}
      </div>}
      {choices.length > 0 && (
        <fieldset className="decision-choices" disabled={busy || stale}>
          <legend>回答案</legend>
          {choices.map((choice) => (
            <button key={choice.label} type="button" className="decision-choice" onClick={() => select(choice)}
              aria-pressed={draft.text === choice.label || draft.text.startsWith(choice.label + "\n")}>
              <span>{choice.label}{choice.recommended && <small>推奨</small>}</span>
              {choice.consequence}
            </button>
          ))}
        </fieldset>
      )}
      {stale && <p role="alert" className="previous-draft">
        {task.status === "needs_you" && !providerPause(task)
          ? "今回の質問が届く前の下書きです。" : "状況が変わりました。下書きを確認してから送信してください。"}
        <button className="link-btn" type="button" disabled={busy} onClick={() => {
          carryOver();
          box.current?.focus({ preventScroll:true });
        }}>下書きを引き継ぐ</button>
      </p>}
      {quote && <section className="reply-quote" aria-label="返信先">
        <button type="button" className="link-btn" disabled={busy} onClick={() => { setQuote(); box.current?.focus(); }}>引用を外す</button>
        {quote.excerpt ? <div className="selected-excerpt">
          <span>{formatTime(quote.at)} の返答から引用</span>
          <MessageText key={quote.id} text={quoteText ?? ""} />
        </div> : <QuotedReply key={quote.id} label={formatTime(quote.at)} text={quoteText ?? ""} />}
      </section>}
      {picker.control}
      {first && workspace.startError && <p role="alert" className="inline-error workspace-start-error">{workspace.startError}</p>}
      {first && <WorkspaceChoice view={workspace} selected={choice} change={value => {
        workspace.clearError();
        setWorkspace(value);
      }} disabled={busy || stale} changed={outdated} />}
      <textarea data-jump="reply" ref={box} rows={resume ? 1 : 2} aria-label="担当へのメッセージ" placeholder={
        placeholder ? placeholder :
        samePlace ? "再開時の追加指示（任意）" : task.status === "blocked" ? "再開できる理由や変更点を伝える" :
        first ? "追加の指示（任意）" : task.status === "todo" ? "着手前に伝えたい条件や優先事項" :
        choices.length ? "回答案を選ぶか、直接入力" : "担当への回答"
      }
        maxLength={4000} disabled={busy} value={draft.text} onChange={picker.onChange}
        aria-controls={picker.listId} aria-activedescendant={picker.activeId}
        onKeyDown={e => {
          if (e.nativeEvent.isComposing || e.keyCode === 229) return;
          if (picker.onKeyDown(e)) return;
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && task.status === "running") {
            e.preventDefault();
            if (!disabled && !e.repeat) e.currentTarget.form?.requestSubmit();
          }
        }} />
      {message.length > 4000 && <p role="alert">回答は指示先を含め4000文字以内にしてください。</p>}
      <div className="reply-actions">
        {duplicate ? <small role="status">{duplicate}</small> : delivery && !!draft.text.trim() && <small>{delivery}</small>}
        {resume && scheduleResume && !quote && !draft.guide && !stale &&
          <button className={"btn btn-s schedule-resume" + (timed ? " btn-primary" : "")} type="button" disabled={disabled}
            title={after ? after + " 以降にこの仕事だけを1回再開します" : "この仕事だけを15分後に1回再開します"} onClick={scheduleResume.reserve}>
            <Clock3 size={15} aria-hidden="true" />{after ? after + " 以降に再開" : "15分後に再開"}
          </button>}
        <button type="submit" className={timed ? "btn btn-s" : "btn btn-s btn-primary"} disabled={disabled || picker.open}
          title={task.status === "running" ? "Ctrl+Enter で送信" : undefined} aria-keyshortcuts={task.status === "running" ? "Control+Enter Meta+Enter" : undefined}>{submitLabel}</button>
      </div>
    </form>
  );
}
