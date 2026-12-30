import type { BelphClient, PstackCatalog } from "../api/client";
import { containsLine } from "./diff";
import type { TaskDiffView } from "./useTaskDiff";
import { useInstructionEdit, useReplyDraft } from "./ReplyDrafts";
import { useId, useRef, useState } from "react";
import { ChevronDown, TriangleAlert } from "lucide-react";
import type { DecisionChoice, Task, TaskEvent, Verification, ObservedCheck } from "../api/types";
import { planRequest, startCondition, automaticStep, operationConcern, normalRecheck, checkStatus, currentOutcome, formatTime, linkedCheck, STOPPED_SUFFIX, resolutionLabel, resolutionSummary, verificationSummary, watchEvidence, workProgress } from "./board";
import { SOURCE_GATE, type DevRow } from "./dev";

const labels: Record<string, string> = {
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
  changes: TaskDiffView;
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
  send(message: string, step?: string, guide?: string): Promise<boolean>;
  acknowledge(eventId: number): void;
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
    return { placeholder: "OpenCode に質問・追加指示", next: "実行中の OpenCode に送ります。送信中に追加した指示は次の報告時に渡します。", button: "追加指示を送る" };
  if (t.status === "running" && t.executor === "background" && t.sessionId?.startsWith("codex:"))
    return { placeholder: "Codex に質問・追加指示", next: "実行中の Codex に送ります。受け付けられなければ次の報告時に渡します。", button: "追加指示を送る" };
  if (t.status === "running") return t.executor === "desktop"
    ? { placeholder: "Desktop の会話に追加指示", next: "Desktop の会話に指示を送れます", button: "追加指示を送る" }
    : { placeholder: "次の報告時に渡す質問・追加指示", next: "次の進捗報告時に追加指示を渡します", button: "追加指示を予約" };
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
  if (t.status === "blocked") return { next: "障害が解消したら、担当に再開を指示してください", button: "指示して再開" };
  return { next: "判断や回答を実行役に直接渡せます", button: "回答して再開" };
}

const outcomeLabel = { failed: "失敗", unverified: "未確認", passed: "成功" };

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
    {items.map((v, index) => <li key={index} data-outcome={currentOutcome(task, v)}>
      <strong>{currentOutcome(task, v) !== v.outcome ? "当時は成功・現在未確認" : outcomeLabel[v.outcome]} · {v.method}</strong>
      <span>{v.observation}</span>
      <CheckLink item={v} task={task} />
      {v.guide && <small>実行役が使った手順 · {v.guide}</small>}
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
  const failed = items.filter((c) => c.failed);
  const outdated = items.filter((c) => c.outdated && !c.failed);
  const other = items.filter((c) => !c.failed && !c.outdated);
  const recovered = other.filter(c => c.recovered && c.exitCode === 0).length;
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
          <small key={i}>実行役が使った手順 · {v.guide}</small>)}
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
        正常終了 {other.filter((c) => c.exitCode === 0).length}件{recovered > 0 && `（うち失敗後の再実行 ${recovered}件）`}
        {other.some(c => c.exitCode == null) && ` · 終了コード不明 ${other.filter(c => c.exitCode == null).length}件`}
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
        <strong>当時の結果 · {outcomeLabel[v.outcome]} · {v.method}</strong>
        <span>{v.observation}</span>
        <small>{v.matchedAtReport ? "報告時に実行記録と照合済み" : "実行役の報告のみ"}{v.guide && ` · ${v.guide}`}</small>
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
    <strong>{task.pstackActive ? "pstack 指定 · " : ""}実行役の検証</strong>
    <p>{verificationSummary(task)}</p>
    {!!task.observedChecks?.length && <p>実行記録と対応する報告 {linked}/{items.length}件</p>}
    {stale > 0 && <p>報告後に実行記録が変わった項目 {stale}件</p>}
    {(failed.length + gaps.length) > 0 && <VerificationList task={task} items={[...failed, ...gaps]} />}
    {passed.length === 1 && <VerificationList task={task} items={passed} />}
    {passed.length > 1 && <details>
      <summary>成功した確認方法と結果を表示（{passed.length}件）</summary>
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

export function BriefFacts({ task: { brief } }: Pick<Props, "task">) {
  return (
    <>
      {brief && (brief.evidence || brief.nextStep || brief.handoff) && (
        <dl className="brief-facts" aria-label={brief.handoff ? "推進役の引き継ぎ" : "実行役の報告"}>
          {brief.evidence && <><dt>根拠</dt><dd><MessageText key={brief.evidence} text={brief.evidence} /></dd></>}
          {brief.nextStep && <><dt>次の一手</dt><dd><MessageText key={brief.nextStep} text={brief.nextStep} /></dd></>}
          {brief.handoff && <><dt>推進役から</dt><dd className="num"><time dateTime={brief.reportedAt}>{formatTime(brief.reportedAt)}</time></dd></>}
        </dl>
      )}
    </>
  );
}

export function PhaseCheck({ task, row, approval }: Pick<Props, "task" | "row" | "approval">) {
  const active = row?.gate?.id === task.id ? row.cells.find(c => c.verifier === "reviewer")
    : row?.task.id === task.id ? row.cells.find((c) => c.state === "active") : undefined;
  const issues = active?.items.filter(i => !i.check?.stale && (i.status === "human" || i.status === "ng"))
    .sort((a, b) => Number(b.status === "human") - Number(a.status === "human")) ?? [];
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
    draft.text || draft.target || draft.line || draft.sending || busy) return;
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
  const observed = task.observedChecks?.length ?? 0;
  const label = summary ? "検証報告 · " + summary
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

export default function TaskBrief(props: Props) {
  const { task, row, events, busy, send } = props;
  const panel = useRef<HTMLElement>(null);
  const { next, button, placeholder } = guidance(props);
  const history = events.filter((e) => labels[e.kind] || (e.kind === "note" && e.text.startsWith("自分:")) ||
    ["progress", "error", "handoff", "retry", "push", "unblock", "status", "result"].includes(e.kind));
  const latest = history[history.length - 1];
  const conversation = history.filter((e) => e.kind === "worker_reply" || e.kind === "instruction" ||
    e.kind === "note" || e.kind === "withdrawn_instruction");
  // 既読にした直後も、読んでいた質問と回答を同じ位置に残す。
  const [readRange, setReadRange] = useState<Task["unreadReplies"]>();
  const highlight = task.unreadReplies ?? readRange;
  const thread = conversation.length > 0 && <Conversation messages={conversation} task={task} highlight={highlight}
    readReplies={(through) => { setReadRange(task.unreadReplies); props.readReplies(through); }} busy={busy} />;
  const uncertain = history.filter(e => e.kind === "uncertain_instruction" && (task.uncertainInstructions?.includes(e.id) ?? true));
  const missed = history.filter(e => e.kind === "missed_instruction" && (task.missedInstructions?.includes(e.id) ?? true));
  const { draft, setText } = useReplyDraft(task);
  const [manual, setManual] = useState<string>();
  const queued = task.queued && props.autopilot && task.status !== "needs_you";
  const offerManual = (props.handled || queued) && manual !== task.updatedAt && !draft.text && !draft.target && !draft.line && !draft.sending;
  const reply = button && (offerManual
    ? <button type="button" className="link-btn" onClick={() => setManual(task.updatedAt)}>
        {task.status === "needs_you" ? "自分で回答する" : task.status === "todo" ? "順番を待たずに開始する" : "自分で再開する"}
      </button>
    : <TaskReply task={task} changes={props.changes} pstackClient={props.pstackClient} placeholder={placeholder} delivery={placeholder && next} button={button} busy={busy} send={send} />);
  const ask = useWorkerQuestion(task, busy, !!button, panel);
  const failure = task.retryAt && [...history].reverse().find((e) => e.kind === "error");
  const watch = task.status === "blocked" && task.watch && /^https:\/\/github\.com\//.test(task.watch.url) ? task.watch : null;
  const evidence = watchEvidence(task);
  const summary = latest?.text.replace(/^(要対応|ブロック|停止): /, "");
  const show = latest && task.status !== "done" && task.status !== "dropped"
    && ![task.statusLine, task.needs, task.result, task.blocker].some((value) => value === latest.text || value === summary)
    && ((task.status !== "needs_you" && task.status !== "todo") || latest.kind === "error")
    && !labels[latest.kind] && latest.kind !== "note"
    && !(task.retryAt && (latest.kind === "retry" || latest === failure));
  return (
    <section ref={panel} className="task-brief" aria-label="状況と次の一手">
      {(missed.length > 0 || uncertain.length > 0) && <section className="delivery-issues" aria-label="指示の送信を確認">
        {uncertain.length > 0 && <p role="status">実行役の受信を確認できませんでした。重複を避けるため自動再送はしません。</p>}
        {[...uncertain, ...missed].map(item => (
          <article key={item.id}>
            <strong>{item.kind === "missed_instruction" ? "未送信" : "受信未確認"} · {formatTime(item.at)}</strong>
            <MessageText text={item.text} />
            {button && item.kind === "missed_instruction" && !draft.text && !draft.target && !draft.line &&
              <button type="button" className="link-btn" disabled={busy || draft.sending}
                onClick={() => setText(item.text, props.pstackClient && task.pstackActive ? item.requestedGuide : undefined)}>未送信の文を使う</button>}
            <button type="button" className="link-btn" disabled={busy} onClick={() => props.acknowledge(item.id)}>確認済みにする</button>
          </article>
        ))}
      </section>}
      {!props.approval && task.status === "running" && task.quietSince &&
        <p className="brief-event" role="status"><strong>実行役から10分以上更新がありません</strong>
          {" · "}<time dateTime={task.quietSince}>{formatTime(task.quietSince)}</time> 以降、新しい動きを確認できていません。
          {task.activity ? "操作の終了通知を待っています。長い処理が進んでいる場合もあります。" : "現在、終了待ちとして記録された操作はありません。"}</p>}
      {!props.approval && <ActiveOperations task={task} ask={ask} />}
      {!offerManual && <BriefFacts task={task} />}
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
      {highlight && thread}
      {!props.approval && <PhaseCheck task={task} row={row} approval={false} />}
      {failure && <p className="brief-event">前回のエラー · {failure.text}</p>}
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
      {!highlight && thread}
      <LastPlan task={task} />
    </section>
  );
}

function InstructionQueue({ task, events, busy, withdraw, revise }: Pick<Props, "task" | "events" | "busy" | "withdraw" | "revise">) {
  const history = task.instructionQueue ? events.filter(e => task.instructionQueue!.some(q =>
    q.id === e.id && q.kind === e.kind && (q.revision ?? 0) === (e.revision ?? 0))) : events;
  const { edit, change, save } = useInstructionEdit(task.id);
  const current = edit && history.find(e => e.id === edit.id && e.kind === edit.kind && e.revision === edit.revision);
  const keepGuide = edit?.guide && edit.text.trim().replace(/^「[^\n]*」について\n/, "").startsWith(`pstack の ${edit.guide} を参照して、`);
  const recipient = task.sessionId?.startsWith("opencode:") ? "OpenCode" : "Codex";
  const sending = history.filter((e) => e.kind === "steering_instruction" || e.kind === "launching_instruction");
  const pending = history.filter((e) => e.kind === "pending_instruction" || e.kind === "retry_instruction");
  return (
    <>
      {sending.map((item) => <div className="brief-pending" key={item.id} data-instruction-id={item.id} tabIndex={-1}>
        <p role="status">{item.kind === "launching_instruction" ? "再開処理中 · 取り消し不可" : recipient + " に送信中"}</p>
        <MessageText text={item.text} />
      </div>)}
      {pending.length > 0 && <div className="brief-pending">
        <p role="status">送信待ち {pending.length} 件</p>
        {pending.map((item) => <div key={item.id} data-instruction-id={item.id} tabIndex={-1}>
          <MessageText text={item.text} />
          {item.revision != null && !edit && <button className="link-btn" type="button" disabled={busy}
            onClick={() => change({ id: item.id, revision: item.revision!, kind: item.kind, guide: item.requestedGuide,
              original: item.text, text: item.text, saving: false })}>編集</button>}
          <button className="link-btn" type="button" disabled={busy || edit?.id === item.id}
            onClick={() => void withdraw(item.id, item.revision)}>
            {item.kind === "retry_instruction" ? "再開時の送信を取り消す" : "取り消す"}
          </button>
        </div>)}
      </div>}
      {edit && <section className="instruction-edit" aria-label="指示の編集">
        <strong>送信前の指示を編集</strong>
        <p>{current ? "編集中も送信は進みます。保存前に送信が始まった場合は元の文が届きます。"
          : "指示の内容か送信状況が変わりました。編集は反映されていません。文面をコピーできます。"}</p>
        <textarea aria-label="編集する指示" rows={3} maxLength={4000} disabled={busy || edit.saving} readOnly={!current}
          value={edit.text} onChange={e => change({ ...edit, text: e.target.value })} />
        {edit.guide && <p>{keepGuide ? "指定手順 · " : "保存すると手順指定を解除 · "}{edit.guide}</p>}
        <button className="link-btn" type="button" disabled={edit.saving} onClick={() => change()}>編集を破棄</button>
        <button className="btn btn-s btn-primary" type="button"
          disabled={busy || edit.saving || !current || !edit.text.trim() || edit.text.trim() === edit.original}
          onClick={() => save(d => revise(d.id, d.revision, d.kind, d.text.trim()))}>指示を更新</button>
      </section>}
    </>
  );
}

export function MessageText({ text, className }: { text: string; className?: string }) {
  const [open, setOpen] = useState(false);
  const lines = text.split("\n");
  const limit = className ? 100 : 160;
  if (text.length <= limit && lines.length <= 4) return <p className={className}>{text}</p>;
  const preview = Array.from(text.trim().split("\n").slice(0, 3).join(" ")).slice(0, Math.min(100, limit - 24)).join("");
  return (
    <details className="brief-long" onToggle={event => setOpen(event.currentTarget.open)}>
      <summary>{open ? <small>折りたたむ</small>
        : <span className={className}>{preview}… <small>全文を読む</small></span>}</summary>
      <p>{text}</p>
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

export function hasUnreadRange(task: Task, events: TaskEvent[]) {
  const unread = task.unreadReplies;
  if (!unread) return true;
  const ids = new Set(events.filter(e => e.taskId === task.id && e.kind === "worker_reply"
    && e.id >= unread.firstId && e.id <= unread.lastId).map(e => e.id));
  return ids.size === unread.count && ids.has(unread.firstId) && ids.has(unread.lastId);
}

function Conversation({ messages, task, busy, readReplies, highlight }: Pick<Props, "task" | "busy" | "readReplies"> & { messages: TaskEvent[]; highlight: Task["unreadReplies"] }) {
  const running = task.status === "running";
  const unread = task.unreadReplies;
  const inRange = (id: number) => highlight && id >= highlight.firstId && id <= highlight.lastId;
  const isUnread = (id: number) => unread && inRange(id);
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
  const recent = entries.filter(e => e === last || e === previous || e.awaitingReply || e.id === previous?.replyEventId ||
    (e.kind === "worker_reply" && inRange(e.id)) ||
    (e.replyEventId != null && inRange(e.replyEventId)));
  const visible = expanded ? entries : recent;
  const label = (e: TaskEvent) => {
    if (e === previous) return "同じ質問への前回の回答";
    if (e.laterAnswerId) return "自分 · 同じ質問に新しい回答あり";
    if (e.answeredQuestion) return "自分 · 回答";
    if (e.kind === "worker_reply") return isUnread(e.id) ? "実行役 · 未読" : "実行役";
    if (e.kind === "withdrawn_instruction") return "自分 · 取り消し済み";
    if (e.awaitingReply && e.replyProgress) return running ? "自分 · 結果待ち" : "自分 · 最終回答未記録";
    if (e.awaitingReply) return running ? "自分 · 送信済み・返答待ち" : "自分 · 返答未記録";
    return e.replyEventId && !replies.has(e.replyEventId) ? "自分 · 返答あり" : "自分";
  };
  const body = (e: TaskEvent) => <>
    <span>{label(e)}</span>
    <time dateTime={e.at}>{formatTime(e.at)}</time>
    <QuestionGuide event={e} />
    {e.answeredQuestion && e !== previous && <MessageText text={`質問 · ${e.answeredQuestion}`} />}
    <MessageText text={e.kind === "note" ? e.text.replace(/^自分:\s*/, "") : e.text} />
    <ReplyProgress task={task} event={e} />
  </>;
  return (
    <section className="brief-messages" aria-label="担当とのやりとり">
      {entries.length > recent.length && <button type="button" className="link-btn" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
        {expanded ? "最新のやりとりに戻す" : `直近のやりとりを表示（${messages.length}件）`}
      </button>}
      {visible.map(e => {
        const batch = questions.get(e.id);
        return <div key={e.id} className={e.kind === "worker_reply" ? "from-worker" : "from-user"}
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

const questions = [
  ["ketchup", "進捗を要約", "前回の連絡から変わったこと、残りの作業、私の判断が必要な点を分けて簡潔に返信してください。"],
  ["why", "判断の根拠", "現在の方針を選んだ理由と、判断に使った事実・記録を簡潔に返信してください。"],
  ["blast-radius", "変更の影響範囲", "影響する機能・呼び出し元と、影響を確認した範囲・未確認の範囲を分けて返信してください。"],
  ["in-your-own-words", "目的と完了条件", "この仕事の目的と、どこまで確認できれば完了と考えているかを自分の言葉で返信してください。"],
  ["show-me-your-work", "作業の経緯", "これまでの作業を、実施したこと・判断の理由・確認結果の順で簡潔に返信してください。"],
] as const;

function PstackRequests({ client, onChoose, busy }: {
  client: BelphClient; onChoose: (text: string, guide: string) => void; busy: boolean;
}) {
  const [catalog, setCatalog] = useState<PstackCatalog>();
  const [failed, setFailed] = useState(false);
  const [query, setQuery] = useState("");
  const all = [...(catalog?.guides ?? []), ...(catalog?.playbooks ?? [])];
  const terms = query.trim().toLowerCase().split(/\s+/);
  const matches = all.filter(({ name, when }) => {
    const label = questions.find(([id]) => id === name)?.[1] ?? "";
    const keywords = [name, when, label].join(" ").toLowerCase();
    return terms.every(term => keywords.includes(term));
  });
  const available = questions.filter(([name]) => matches.some(g => g.name === name));
  const others = matches.filter(g => !questions.some(([id]) => id === g.name));
  const choose = (name: string, text: string) => onChoose(
    `pstack の ${name} を参照して、${text}追加の変更や外部送信は不要です。`, name);

  return <details className="pstack-requests" onToggle={e => {
    if (!e.currentTarget.open) return;
    setFailed(false);
    setQuery("");
    setCatalog(undefined);
    client.checkPstack().then(setCatalog, () => setFailed(true));
  }}>
    <summary>pstack の手順で実行役に質問</summary>
    {failed ? <p role="alert">手順を確認できません。設定で pstack の状態を確認してください。</p>
      : !catalog ? <p>手順を確認中…</p>
      : !all.length ? <p>質問に使える手順が見つかりません。</p>
      : <>
        <p>選んだ質問を下書きに入れます。送信前に編集できます。</p>
        <input type="search" aria-label="pstack の手順を検索" placeholder={`名前や用途で検索（全${all.length}件）`}
          value={query} onChange={e => setQuery(e.target.value)}
          onKeyDown={e => { if (e.key === "Enter" && !e.nativeEvent.isComposing) e.preventDefault(); }} />
        {!matches.length && <p role="status">該当する手順がありません。</p>}
        {available.map(([name, label, text]) => <button type="button" className="btn btn-s" disabled={busy}
          key={name} onClick={() => choose(name, text)}>
          {label} <small>{name}</small>
        </button>)}
        {!!others.length && <div className="pstack-results">
          {others.map(({ name, when }) => <button type="button" key={name} disabled={busy}
            onClick={() => choose(name, "この手順に照らして、現状の根拠・不足している確認・次の一手を簡潔に返信してください。")}>
            {when}<small>{name}</small>
          </button>)}
        </div>}
      </>}
  </details>;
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

export function WorkerPlan({ task, events, busy: pendingAction, focusReply }: Pick<Props, "task" | "busy" | "events"> & { focusReply?: () => void }) {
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

function TaskReply({ task, changes, button, busy: pending, send, pstackClient, placeholder, delivery }: Pick<Props, "task" | "changes" | "busy" | "send" | "pstackClient"> & {
  button: string; placeholder?: string; delivery?: string;
}) {
  const choices = task.status === "needs_you" ? task.brief?.choices ?? [] : [];
  const { draft, setText, setTarget, setLine, submit, stale, carryOver } = useReplyDraft(task);
  const { target, line } = draft;
  const missingLine = line && !containsLine(changes.diff, line);
  const busy = pending || draft.sending;
  const work = workProgress(task);
  const selected = target && work?.steps[target.index];
  const changed = target && (selected?.text !== target.text || selected.status !== target.status);
  const message = (target ? `「${target.text}」について\n` : "") + draft.text.trim()
    + (line ? `\n対象行 · ${line.label}` : "");
  const disabled = busy || stale || !!changed || !!missingLine || (!!line && changes.loading)
    || !draft.text.trim() || message.length > 4000;
  const box = useRef<HTMLTextAreaElement>(null);
  const select = (choice: DecisionChoice) => {
    const current = draft.text;
    const previous = choices.find((c) => current === c.label || current.startsWith(c.label + "\n"));
    const rest = previous ? current.slice(previous.label.length).replace(/^\n/, "") : current;
    setText([choice.label, rest].filter(Boolean).join("\n"));
    box.current?.focus();
  };
  return (
    <form onSubmit={async (e) => {
      e.preventDefault();
      if (!disabled) {
        await submit(() => send(message, target ? JSON.stringify(target) : undefined, draft.guide));
      }
    }}>
      {pstackClient && task.pstackActive && task.status === "running" && task.executor === "background" && !draft.text &&
        <PstackRequests client={pstackClient} busy={busy} onChoose={(text, name) => {
          setText(text, name);
          box.current?.focus();
        }} />}
      {draft.guide && <p className="brief-event">指定手順 · {draft.guide}（冒頭の指定を削除すると解除）</p>}
      {task.status === "running" && task.quietSince && !draft.text && !target && !line &&
        <button type="button" className="link-btn" disabled={busy} onClick={() => {
          setText("今の作業を中断せず、次に報告できる時点で、最後に確認した結果・現在の処理や待ちの理由・次の一手を返信してください。");
          box.current?.focus();
        }}>進捗を尋ねる文を下書きに入れる</button>}
      {line && <p className="step-target">
        {missingLine && !changes.loading && <strong role="alert">対象行を確認できません。選び直すか、指定を外してください。</strong>}
        {line.label} <button type="button" className="link-btn" disabled={busy} onClick={() => setLine()}>行の指定を外す</button>
      </p>}
      {target && <p className="step-target">
        {changed && <strong role="alert">対象の状況が変わりました。選び直すか、指定を外してください。</strong>}
        指示先 · {target.text} <button type="button" className="link-btn" disabled={busy} onClick={() => setTarget(null)}>指定を外す</button>
      </p>}
      {task.status === "needs_you" && task.previousAnswer && <div className="previous-answer">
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
          <legend>回答案を選んで編集</legend>
          {choices.map((choice) => (
            <button key={choice.label} type="button" className="decision-choice" onClick={() => select(choice)}
              aria-pressed={draft.text === choice.label || draft.text.startsWith(choice.label + "\n")}>
              <span>{choice.label}{choice.recommended && <small>推奨</small>}</span>
              {choice.consequence}
            </button>
          ))}
        </fieldset>
      )}
      {stale && <p role="alert">状況が変わりました。下書きを確認してから送信してください。
        <button className="link-btn" type="button" disabled={busy} onClick={carryOver}>下書きを引き継ぐ</button>
      </p>}
      <textarea data-jump="reply" ref={box} rows={2} aria-label="担当へのメッセージ" placeholder={
        line ? "この行について実行役に質問・追加指示" : placeholder ? placeholder :
        task.status === "blocked" ? "再開できる理由や変更点を伝える" :
        task.status === "todo" ? "着手前に伝えたい条件や優先事項" :
        choices.length ? "自分の言葉で回答することもできます" : "担当への回答"
      }
        maxLength={4000} disabled={busy} value={draft.text} onChange={(e) => setText(e.target.value)} />
      {message.length > 4000 && <p role="alert">回答は指示先を含め4000文字以内にしてください。</p>}
      <div className="reply-actions">
        {delivery && !!draft.text.trim() && <small>{delivery}</small>}
        <button className="btn btn-s btn-primary" disabled={disabled}>{button}</button>
      </div>
    </form>
  );
}
