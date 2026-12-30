import { ChevronRight, RefreshCw, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { BelphClient } from "../api/client";
import type { Snapshot } from "../api/types";
import { handlingStep } from "../lib/overview";
import { errorText, formatTime, STATUS_LABEL } from "./board";
import { effortReport, elapsed } from "./effort";
import "./effort.css";

interface Props {
  client: BelphClient;
  snapshot: Snapshot;
  onClose(): void;
  onOpenTask(id: number): void;
}

const filters = [
  ["assisted", "追加対応あり"], ["independent", "追加対応なしで完了"], ["completed", "完了"], ["recent", "すべて"],
] as const;
const operationFilters = [
  ["incidents", "失敗・取消の再確認が必要になった仕事"],
  ["selfReviewed", "検出後に追加対応なしで再確認・完了"],
  ["assistedReviews", "検出後に追加対応・引き継ぎあり"],
] as const;
type Filter = typeof operationFilters[number][0] | typeof filters[number][0] | "open" | "repeated" | "continued" | "failures" | "recovered";

export default function EffortDialog({ client, snapshot, onClose, onOpenTask }: Props) {
  const ref = useRef<HTMLDialogElement>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const [selection, setFilter] = useState<Filter>();
  const [request, setRequest] = useState(() => ({ snapshot, at: Date.now() }));
  const [report, setReport] = useState<ReturnType<typeof effortReport>>();
  const [error, setError] = useState("");
  const refresh = () => {
    setError("");
    setReport(undefined);
    setRequest({ snapshot, at: Date.now() });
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
  const filter = selection ?? (report?.assisted.length ? "assisted" : report?.independent.length ? "independent" : "recent");
  const rows = report?.[filter] ?? [];
  const pending = new Set(request.snapshot.approvals.filter(a => a.status === "pending").map(a => a.taskId));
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
      {error ? <p role="alert">実績を取得できませんでした。{error}</p> : !report ? <p role="status">集計中…</p> : <>
        <div className="effort-overview">
          <div className="effort-result">
            <span>直近7日に作成した AI 担当の仕事 {report.recent.length}件</span>
            <h3>追加対応なしで完了 <strong className="num">{report.independent.length}件</strong></h3>
            <p>完了 {report.completed.length}件{report.recent.length > 0 && `（${Math.round(100 * report.completed.length / report.recent.length)}%）`} · 追加対応 {report.actions}回
              {report.median !== null && ` · 結果報告までの中央値 ${elapsed(report.median)}（${report.timed}件）`}</p>
          </div>
          <details className="effort-breakdown">
            <summary>検証・追加対応の内訳と集計条件</summary>
            {report.decisions > 0 && <p>許可・却下 {report.decisions}回</p>}
            {(report.repeatReads > 0 || report.revokedReads > 0) && <p>
              再読み込みの自動許可 {report.repeatReads}回 · 許可の解除 {report.revokedReads}回
            </p>}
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
                同じ質問への再回答 {report.repeatedQuestions}回 · 同じパスへの再申請 {report.repeats}回
                <span>{filter === "repeated" ? "全件に戻す" : `該当する仕事 ${report.repeated.length}件`}</span>
              </button>}
            <details>
              <summary>集計の範囲と数え方</summary>
              <p>操作の再確認は、実行役への照合依頼中や完了後に失敗・取消が届いた仕事を数えます。最初の検出以降に追加対応や人への引き継ぎがなく、全件の再確認と結果報告があり、現在の検証にも未確認点が残っていなければ「検出後に追加対応なしで再確認・完了」に含めます。検出前の対応は問いません。再確認中や取りやめなどはどちらの内訳にも入らない場合があります。</p>
              <p>検証コマンドの失敗は、未解決の失敗または導入後の再実行で正常終了した記録がある仕事を数えます。同じ条件での連続失敗は、正常終了に変わった時に1回だけ記録します。再検証後の追加対応なし完了は、仕事全体で追加対応なし、かつ現在の検証記録に失敗・未確認・変更後の再確認が残っていない仕事です。正常終了だけでは修正の成否は分かりません。</p>
              <p>「過去の回答を確認して続行」は、再質問を保留した直後の進捗・完了報告に実行役が該当する回答番号と理由を記した回数です。その後に人の判断が必要になった仕事も含みます。</p>
              <p>現在の担当がバックグラウンドまたは Desktop のチケットを数えます。完了率の分母には未着手と取りやめも含めます。中央値は完了した仕事の作成から最後の結果報告までです。</p>
              <p>追加対応は記録された回答・指示（アシスタント経由や未送信を含む）、許可・却下、再読み込みの許可の解除、停止・手動完了です。自動許可は、再読み込みに対して Belph が許可を送った回数です。追加対応には含めません。取り消した指示は除きます。追加対応なしの完了には結果報告があり、人への引き継ぎもない仕事だけを数えます。同じ質問への再回答は、同一チケットの同じ質問文に直接回答した2回目以降の回数です。回答内容が変わった場合も含みます。再回答と再申請は追加対応の内訳です。同じパスへの再申請は、同一チケットの OpenCode 形式のファイルパスが一致する2回目以降の判断です。操作の種類は異なる場合があります。外部の会話や成果物の品質は判定しません。</p>
            </details>
          </details>
        </div>
        <div className="effort-list-head">
          <select aria-label="表示する実績" value={filters.some(([key]) => filter === key) ? filter : ""}
            onChange={e => setFilter(e.target.value as Filter)}>
            {!filters.some(([key]) => filter === key) && <option value="" disabled>仕事を絞り込む</option>}
            {filters.map(([key, label]) => <option key={key} value={key}>{label}{key !== "independent" && `（${report[key].length}件）`}</option>)}
          </select>
          {!filters.some(([key]) => filter === key) &&
          <strong>{filter === "open" ? "期間を問わず未完了" : filter === "failures" ? "検証コマンドの失敗あり"
            : filter === "recovered" ? "再検証後に追加対応なしで完了" : filter === "repeated" ? "再回答・再申請あり" : filter === "continued" ? "回答を確認して続行" : [...filters, ...operationFilters].find(([key]) => key === filter)?.[1]} {rows.length}件</strong>}
          {rows.length > 1 && filter !== "independent" && <span>追加対応が多い順</span>}
          <button type="button" className="link-btn" aria-pressed={filter === "open"}
            onClick={() => setFilter(filter === "open" ? "recent" : "open")}>
            {filter === "open" ? "直近7日に戻す" : `以前の仕事も含む未完了 ${report.open.length}件`}
          </button>
        </div>
        <div className="effort-list" key={filter}>
          {!rows.length && <p>該当する仕事はありません。</p>}
          {rows.map(({ task, counts: c, independent, duration, open, failedChecks }) => {
            const handling = handlingStep(request.snapshot, task);
            const labels = [
              failedChecks && `未解決の検証失敗 ${failedChecks}件`,
              c.operationIncidents > 0 && `操作の再確認 ${c.operationReconciliations}/${c.operationIncidents}件`,
              c.assistedSinceIssue && "検出後に追加対応・引き継ぎあり",
              c.checkRecoveries && `失敗後に正常終了 ${c.checkRecoveries}回`,
              c.replies && `回答・指示 ${c.replies}回`,
              c.answerContinuations && `過去の回答を確認して続行 ${c.answerContinuations}回`,
              c.repeatedQuestions && `うち同じ質問への再回答 ${c.repeatedQuestions}回`,
              c.decisions && `許可・却下 ${c.decisions}回`,
              c.repeatedPaths && `うち同一パスの再申請 ${c.repeatedPaths}回`,
              c.repeatReads && `再読み込みの自動許可 ${c.repeatReads}回`,
              c.revokedReads && `許可の解除 ${c.revokedReads}回`,
              c.manual && `停止・手動完了 ${c.manual}回`, c.unsent && `未送信 ${c.unsent}件`,
              c.handoffs && `人へ ${c.handoffs}回`, c.retries && `再試行 ${c.retries}回`, c.resumes && `再開 ${c.resumes}回`,
              independent && filter !== "independent" && "追加対応なし", duration !== null && `結果まで ${elapsed(duration)}`,
              open && `作成から ${elapsed(request.at - Date.parse(task.createdAt))}`,
            ].filter(Boolean);
            return (
              <button key={task.id} type="button" onClick={() => { onClose(); onOpenTask(task.id); }}>
                <span className="effort-ticket">
                  <strong>#{task.id} {task.title}</strong>
                  {filter !== "independent" && filter !== "completed" && <span className={`st-${pending.has(task.id) ? "needs_you" : handling ? "running" : task.status}`}>{pending.has(task.id) ? "承認待ち" : handling ?? STATUS_LABEL[task.status]}</span>}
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
