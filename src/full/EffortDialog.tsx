import { approvalHeadline } from "../lib/approval";
import { ChevronRight, RefreshCw, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { BelphClient } from "../api/client";
import type { ChecksView, Snapshot, TaskEffort } from "../api/types";
import { handlingStep, lateResumeReset, taskWaitReason } from "../lib/overview";
import { scheduledResume } from "../lib/rateLimit";
import { completionFile, resultPreview, automaticStep, blockerReason, buildBoard, errorText, formatTime, planRequest, providerPause, runningFocus, startCondition, STATUS_LABEL, verificationConcern } from "./board";
import { effortReport, elapsed } from "./effort";
import { reviewCompletion, SOURCE_GATE } from "./dev";
import "./effort.css";

interface Props {
  client: BelphClient;
  snapshot: Snapshot;
  checks: ChecksView | null;
  onClose(): void;
  onOpenTask(id: number): void;
}

const filters = [
  ["assisted", "追加対応あり"], ["handedOff", "人への引き継ぎ"], ["independent", "追加対応なしで完了"], ["completed", "完了"], ["recent", "すべて"],
] as const;
const operationFilters = [
  ["incidents", "失敗・取消の再確認が必要になった仕事"],
  ["selfReviewed", "検出後に追加対応なしで再確認・完了"],
  ["assistedReviews", "検出後に追加対応・引き継ぎあり"],
] as const;
type Filter = typeof operationFilters[number][0] | typeof filters[number][0] | "open" | "repeated" | "continued" | "failures" | "recovered";
type EffortRow = ReturnType<typeof effortReport>["recent"][number];
type Actions = Pick<TaskEffort, "replies" | "decisions" | "manual" | "unsent" |
  "manualResumes" | "resumeSchedules" | "resumeCancellations">;

function actionLabels(c: Actions | TaskEffort) {
  const repeats = "taskId" in c ? c : undefined;
  return [
    c.replies && `回答・指示 ${c.replies}回`,
    repeats?.repeatedQuestions && `うち同じ質問への再回答 ${repeats.repeatedQuestions}回`,
    c.decisions && `許可・却下 ${c.decisions}回`,
    repeats?.repeatedPaths && `うち同一パスの再申請 ${repeats.repeatedPaths}回`,
    c.manualResumes && `手動再開 ${c.manualResumes}回`,
    c.resumeSchedules && `再開の予約・変更 ${c.resumeSchedules}回`,
    c.resumeCancellations && `予約の取消 ${c.resumeCancellations}回`,
    c.manual && `停止・手動完了 ${c.manual}回`,
    c.unsent && `未送信 ${c.unsent}件`,
  ].filter(Boolean);
}

/** 完了と「追加対応なしで完了」の違いを、実際の記録から説明する。 */
function reportIssue({ task, duration, counts }: EffortRow, at: number) {
  if (task.status !== "done") return null;
  const file = completionFile(task);
  if (file?.conflict) return file.label + " · " + file.fileName;
  const concern = verificationConcern(task);
  if (concern) return concern;
  if (duration !== null) return null;
  if (!counts.resultAt) return "結果報告の記録がありません";
  const result = Date.parse(counts.resultAt);
  if (result < Date.parse(task.createdAt)) return "結果報告が作成時刻より前です";
  if (result > at) return "結果報告が集計時刻より後です";
  return "結果報告までの時間を確認できません";
}

function rowStatus(snapshot: Snapshot, { task }: EffortRow, at: number, approval: boolean) {
  if (approval) return { tone: "needs_you", label: "承認待ち" };
  const once = scheduledResume(task);
  if (once) {
    const start = Date.parse(once);
    const reset = lateResumeReset(snapshot, task);
    if (reset != null) {
      const time = (ms: number) => formatTime(new Date(ms).toISOString(), new Date(at));
      return {
        tone: "needs_you", label: "予約を確認",
        detail: `利用枠の更新前に予約が切れます · 予約期限 ${time(start + 3600000)} · 更新予定 ${time(reset * 1000)}`,
      };
    }
    return { tone: "todo", label: start <= at ? "再開待ち" : "再開予約済み" };
  }
  return handlingStep(snapshot, task) ? { tone: "running", label: "対応中" }
    : { tone: task.status, label: STATUS_LABEL[task.status] };
}

function reasonFor(snapshot: Snapshot, checks: ChecksView | null, { task }: EffortRow, at: number) {
  const handling = handlingStep(snapshot, task);
  const automatic = handling && !task.resumeOnceAt ? handling : automaticStep(task, snapshot.settings.autopilot, taskWaitReason(snapshot, task), new Date(at));
  if (automatic) return automatic;
  switch (task.status) {
    case "needs_you": return providerPause(task)?.title || planRequest(task)?.text || task.needs || task.statusLine;
    case "blocked": return blockerReason(task.blocker ?? "") || task.statusLine;
    case "running": return runningFocus(task)?.text;
    case "todo": return startCondition(task, snapshot.settings.autopilot);
    case "done": return reviewCompletion(task, checks, "effort")?.text ?? (task.result ? resultPreview(task.result) : task.statusLine);
    default: return task.result || task.statusLine;
  }
}

export default function EffortDialog({ client, snapshot, checks, onClose, onOpenTask }: Props) {
  const ref = useRef<HTMLDialogElement>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const [selection, setSelection] = useState<Filter>();
  function setFilter(value: Filter) {
    if (ref.current) ref.current.scrollTop = 0;
    setSelection(value);
  }
  const [request, setRequest] = useState(() => ({ snapshot, checks, at: Date.now() }));
  const [report, setReport] = useState<ReturnType<typeof effortReport>>();
  const [error, setError] = useState("");
  const refresh = () => {
    setError("");
    setReport(undefined);
    setRequest({ snapshot, checks, at: Date.now() });
  };
  useEffect(() => {
    const dialog = ref.current!;
    if (dialog.showModal) dialog.showModal();
    else dialog.open = true;
    title.current?.focus();
    return () => dialog.close?.();
  }, []);
  useEffect(() => {
    let live = true;
    client.getTaskEffort().then((records) => {
      if (live) setReport(effortReport(request.snapshot.tasks, records, request.at));
    }).catch((e) => { if (live) setError(errorText(e)); });
    return () => { live = false; };
  }, [client, request]);
  const handedOff = report?.recent.filter(row => row.counts.handoffs > 0) ?? [];
  const filter = selection ?? (report?.assisted.length ? "assisted" : handedOff.length ? "handedOff" : report?.completed.length ? "completed" : "recent");
  const data = report && { ...report, handedOff };
  const actions = report ? actionLabels(report) : [];
  const rows = data?.[filter] ?? [];
  const { approvals } = buildBoard(request.snapshot.tasks, request.snapshot.approvals);
  const issues = new Map(report?.completed.map(row => [row.task.id, reportIssue(row, request.at)]));
  const ordered = filter === "completed" || filter === "independent"
    ? [...rows].sort((a,b) => Number(!!issues.get(b.task.id)) - Number(!!issues.get(a.task.id)))
    : rows;
  return (
    <dialog ref={ref} className="effort" aria-label="仕事の実績" onCancel={onClose}
      onKeyDown={(e) => { if (e.key === "Escape") { e.stopPropagation(); e.preventDefault(); onClose(); } }}>
      <header className="settings-head">
        <h2 tabIndex={-1} ref={title}>仕事の実績</h2>
        <span>{formatTime(new Date(request.at).toISOString())} 集計</span>
        <button type="button" className="icon-btn" aria-label="実績を再集計" onClick={refresh}>
          <RefreshCw aria-hidden="true" />
        </button>
        <button type="button" className="icon-btn" aria-label="実績を閉じる" onClick={onClose}><X aria-hidden="true" /></button>
      </header>
      {error ? <p role="alert">実績を取得できませんでした。{error}</p> : !report || !data ? <p role="status">集計中…</p> :
        !report.recent.length && !report.open.length ? <p>該当する仕事はありません。</p> : <>
        {filter !== "open" && <div className="effort-overview">
          <div className="effort-result">
            <span>直近7日に作成した AI 担当の仕事 {report.recent.length}件</span>
            <h3>追加対応なしで完了 <strong className="num">{report.independent.length}件</strong></h3>
            {report.actions > 0 && <p>追加対応 {report.actions}回 <span>（仕事別の合計）</span></p>}
          </div>
          <details className="effort-breakdown">
            <summary>検証・追加対応の内訳と集計条件</summary>
            {report.recent.length > 0 && <p>完了率 {Math.round(100 * report.completed.length / report.recent.length)}%
              {report.median !== null && ` · 結果報告までの中央値 ${elapsed(report.median)}（${report.timed}件）`}</p>}
            <p>結果報告の時刻が分かり、追加対応も人への引き継ぎもない完了を数えます。品質は判定しません。</p>
            {report.completed.some(row => row.task.source === SOURCE_GATE) &&
              <p>PR レビューは結果報告まで。人による最終確認や GitHub での承認・マージは集計外です。</p>}
            {actions.length > 0 && <p className="effort-actions">{actions.join(" · ")}</p>}
            {report.resumeSchedules > 0 && <p>一括予約は仕事1件につき1回。予約時刻に自動で再開しても加算しません。</p>}
            {(report.repeatReads > 0 || report.revokedReads > 0) && <p>{[
              report.repeatReads && `再読み込みの自動許可 ${report.repeatReads}回`,
              report.revokedReads && `許可の解除 ${report.revokedReads}回`,
            ].filter(Boolean).join(" · ")}</p>}
            {(report.failures.length > 0 || filter === "failures" || filter === "recovered") &&
              <div className="effort-repeated">
                <button type="button" className="link-btn" aria-pressed={filter === "failures"}
                  onClick={() => setFilter(filter === "failures" ? "recent" : "failures")}>
                  検証コマンドの失敗あり {report.failures.length}件
                </button>
                <button type="button" className="link-btn" aria-pressed={filter === "recovered"}
                  onClick={() => setFilter(filter === "recovered" ? "recent" : "recovered")}>
                  うち再検証後に追加対応なしで完了 {report.recovered.length}件
                </button>
              </div>}
            {(report.incidents.length > 0 || operationFilters.some(([key]) => key === filter)) &&
              <div className="effort-repeated">
                {operationFilters.map(([key, label]) => <button key={key} type="button" className="link-btn"
                  aria-pressed={filter === key} onClick={() => setFilter(filter === key ? "recent" : key)}>
                  {label} {report[key].length}件
                </button>)}
              </div>}
            {(report.continued.length > 0 || filter === "continued") &&
              <button type="button" className="link-btn effort-repeated" aria-pressed={filter === "continued"}
                onClick={() => setFilter(filter === "continued" ? "recent" : "continued")}>
                過去の回答を確認して続行 {report.answerContinuations}回
                <span>{filter === "continued" ? "全件に戻す" : `該当する仕事 ${report.continued.length}件`}</span>
              </button>}
            {(report.repeated.length > 0 || filter === "repeated") &&
              <button type="button" className="link-btn effort-repeated" aria-pressed={filter === "repeated"}
                onClick={() => setFilter(filter === "repeated" ? "recent" : "repeated")}>
                {[
                  report.repeatedQuestions && `同じ質問への再回答 ${report.repeatedQuestions}回`,
                  report.repeats && `同じパスへの再申請 ${report.repeats}回`,
                ].filter(Boolean).join(" · ")}
                <span>{filter === "repeated" ? "全件に戻す" : `該当する仕事 ${report.repeated.length}件`}</span>
              </button>}
            <details>
              <summary>集計の範囲と数え方</summary>
              <dl className="effort-definitions">
                <dt>対象</dt><dd>現在の AI 担当分。完了率の分母は未着手・取りやめも含み、時間は作成から最終報告までです。</dd>
                <dt>追加対応</dt><dd>回答・指示、許可・却下、許可解除、停止・手動完了、再開を仕事別に数えます。クリック数や席に戻った回数は集計しません。</dd>
                <dt>指示・許可</dt><dd>アシスタント経由と未送信を含み、取り消した指示と自動許可は除きます。</dd>
                <dt>再開</dt><dd>手動再開、予約・変更、取消を各1回。追加文付きの再開は指示1回です。自動再開・再試行と、旧版で手動か判別できない再開は除きます。</dd>
                {report.repeated.length > 0 && <><dt>再回答・再申請</dt><dd>同じ仕事で2回目以降の回答や判断です。質問は前後の空白と末尾の疑問符・感嘆符を除いて照合します。OpenCode の同じパスへの申請は別の操作も含みます。</dd></>}
                {report.continued.length > 0 && <><dt>回答を確認して続行</dt><dd>再質問を保留し、実行役が過去の回答と続行の理由を報告した回数です。その後に判断が必要になった仕事も含みます。</dd></>}
                {report.incidents.length > 0 && <><dt>操作の再確認</dt><dd>照合中や完了後に失敗・取消を検出した仕事です。検出後に追加対応・引き継ぎがなく、全件の再確認と結果報告を終え、未確認の検証が残らなければ追加対応なしに含めます。</dd></>}
                {report.failures.length > 0 && <><dt>再検証</dt><dd>同じ条件で失敗が続いても、正常終了した時に1回と数えます。仕事全体で追加対応がなく、検証に失敗や未確認点が残らない完了を数えます。</dd></>}
              </dl>
            </details>
          </details>
        </div>}
        <div className="effort-list-head">
          {filter !== "open" && <select aria-label="表示する実績" value={filters.some(([key]) => filter === key) ? filter : ""}
            onChange={e => setFilter(e.target.value as Filter)}>
            {!filters.some(([key]) => filter === key) && <option value="" disabled>仕事を絞り込む</option>}
            {filters.map(([key, label]) => key === "handedOff" && !handedOff.length && filter !== key ? null :
              <option key={key} value={key}>{label}{key !== "independent" && `（${data[key].length}件）`}</option>)}
          </select>}
          {!filters.some(([key]) => filter === key) &&
          <strong>{filter === "open" ? "期間を問わず未完了" : filter === "failures" ? "検証コマンドの失敗あり"
            : filter === "recovered" ? "再検証後に追加対応なしで完了" : filter === "repeated" ? "再回答・再申請あり" : filter === "continued" ? "回答を確認して続行" : [...filters, ...operationFilters].find(([key]) => key === filter)?.[1]} {rows.length}件</strong>}
          {rows.length > 1 && rows.some(row => row.actions) && filter !== "completed" && <span>追加対応が多い順</span>}
          {(report.open.length > 0 || filter === "open") && <button type="button" className="link-btn" aria-pressed={filter === "open"}
            onClick={() => setFilter(filter === "open" ? "recent" : "open")}>
            {filter === "open" ? "直近7日に戻す" : `以前の仕事も含む未完了 ${report.open.length}件`}
          </button>}
        </div>
        <div className="effort-list" key={filter}>
          {!rows.length && <p>該当する仕事はありません。</p>}
          {ordered.map(row => {
            const { task, counts: c, independent, duration, open, failedChecks } = row;
            const approval = approvals.find(a => a.taskId === task.id);
            const status = rowStatus(request.snapshot, row, request.at, !!approval);
            const issue = issues.get(task.id);
            const reason = approval ? approvalHeadline(approval) : issue || status.detail || reasonFor(request.snapshot, request.checks, row, request.at);
            const completedOnly = filter === "independent" || filter === "completed";
            const labels = [
              failedChecks > 0 && !issue && `未解決の検証失敗 ${failedChecks}件`,
              c.operationIncidents > 0 && `操作の再確認 ${c.operationReconciliations}/${c.operationIncidents}件`,
              c.assistedSinceIssue && "検出後に追加対応・引き継ぎあり",
              c.checkRecoveries && `失敗後に正常終了 ${c.checkRecoveries}回`,
              ...actionLabels(c),
              c.revokedReads && `許可の解除 ${c.revokedReads}回`,
              c.handoffs && `人への引き継ぎ ${c.handoffs}回`,
              c.retries && `再試行 ${c.retries}回（自動予約）`,
              c.resumes && `自動再開の手配 ${c.resumes}回`,
              c.repeatReads && `再読み込みの自動許可 ${c.repeatReads}回`,
              c.answerContinuations && `過去の回答を確認して続行 ${c.answerContinuations}回`,
              !completedOnly && independent && "追加対応なし", !completedOnly && duration !== null && `結果まで ${elapsed(duration)}`,
              open && `作成から ${elapsed(request.at - Date.parse(task.createdAt))}`,
            ].filter(Boolean);
            return (
              <button key={task.id} type="button" onClick={() => { onClose(); onOpenTask(task.id); }}>
                <span className="effort-ticket">
                  <strong>#{task.id} {task.title}</strong>
                  {completedOnly && duration !== null && <span className="effort-time">結果まで {elapsed(duration)}</span>}
                  {!completedOnly && <span className={`st-${status.tone}`}>{status.label}</span>}
                  {reason && reason !== task.title && <span className={`effort-reason${issue ? " is-issue" : ""}`}>{reason}</span>}
                  {labels.length > 0 && <small>{labels.join(" · ")}</small>}
                </span>
                <ChevronRight size={16} aria-hidden="true" />
              </button>
            );
          })}
        </div>
      </>}
    </dialog>
  );
}
