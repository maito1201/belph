import { useState } from "react";
import { handlingStep } from "../lib/overview";
import { formatTime, checkHeadline, checkStatus, repeatedFailure, verificationConcern, resolutionSummary, STATUS_LABEL } from "./board";
import type { BoardViewProps } from "./BoardView";
import { useAction } from "./useAction";

type Props = BoardViewProps & { awaiting: ReadonlyMap<number, string> };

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
    const queued = task.instructionQueue ?? [];
    const waiting = task.status === "running" ? task.awaitingReplies ?? 0 : 0;
    const progress = Math.min(waiting, Object.keys(task.pendingProgress ?? {}).length);
    const active = waiting + queued.length;
    const check = task.checkDigest;
    if (!digest && !check && !unread && !delivery && !active) return [];
    const version = JSON.stringify([task.id, digest?.through, check?.through]);
    const labels = [
      ["送信待ち", queued.filter(q => q.kind === "pending_instruction").length],
      ["送信中", queued.filter(q => q.kind === "steering_instruction").length],
      ["再開処理中", queued.filter(q => q.kind === "launching_instruction").length],
      ["再開時に送信", queued.filter(q => q.kind === "retry_instruction").length],
      ["返答待ち", waiting - progress],
      ["結果待ち", progress],
    ].filter(([, count]) => count).map(([label,count]) => label + " " + count + "件");
    const handling = handlingStep(snapshot, task);
    const approval = awaiting.has(task.id);
    const decision = approval || (!handling && task.status === "needs_you");
    const blocked = !approval && !handling && task.status === "blocked";
    const status = approval ? "承認待ち" : handling ? "Belph が対応中" : STATUS_LABEL[task.status];
    const transition = !digest || approval || handling ? status : digest.previous === task.status ? status + "に戻る" : STATUS_LABEL[digest.previous] + " → " + status;
    const priority = delivery ? 4 : decision ? 3 : blocked ? 2 : unread ? 1 : 0;
    return [{ task, active, labels, digest, check, version, latest, unread, missed, uncertain, delivery, priority, blocked, transition,
      next: approval ? null : handling }];
  }).sort((a,b) => b.priority - a.priority || (b.unread?.lastId ?? 0) - (a.unread?.lastId ?? 0)
    || (b.check?.through ?? 0) - (a.check?.through ?? 0)
    || (b.digest?.through ?? 0) - (a.digest?.through ?? 0) || a.task.rank - b.task.rank);
  if (!items.length) return null;
  type Item = (typeof items)[number];
  const filters: [string, string, (item: Item) => boolean][] = [
    ["all", "すべて", () => true],
    ["delivery", "送信の確認", i => !!i.delivery],
    ["unread", "未読の返答", i => !!i.unread],
    ["active", "送信・返答待ち", i => !!i.active],
    ["blocked", "ブロック", i => i.blocked],
    ["checks", "検証の変化", i => !!i.check],
    ["done", "完了", i => i.task.status === "done"],
  ];
  const matches = filters.find(([key]) => key === filter) ?? filters[0];
  const visible = items.filter(matches[2]);
  const changes = visible.filter(i => i.digest || i.check);
  const versions = items.filter(i => i.digest || i.check).map(i => i.version);
  const statuses = items.filter(i => i.digest).length;
  const checksChanged = items.filter(i => i.check).length;
  const deliveries = items.reduce((n,i) => n + i.delivery, 0);
  const activeCount = items.reduce((n,i) => n + i.active, 0);
  const replies = items.reduce((n,i) => n + (i.unread?.count ?? 0), 0);
  const preview = !opened && !deliveries ? items.find(i => i.task.id !== props.selectedId && i.unread?.preview) : undefined;
  const seen = changes.filter(i => opened?.has(i.version));
  const acknowledge = () => client.acknowledgeChanges(
    seen.flatMap(i => i.digest ? [i.digest.through] : []),
    seen.flatMap(i => i.check ? [i.check.through] : []),
  );
  return (
    <details className="board-updates" open={opened !== null}>
      <summary onClick={e => {
        e.preventDefault();
        setOpened(opened ? null : new Set(versions));
        setFilter("all");
      }}>
        <strong>更新のある仕事 {items.length}件</strong>
        {deliveries ? <span className="delivery-count">指示の送信を確認 {deliveries}件</span>
          : replies ? <span className="update-preview">未読の返答 {replies}件{preview && <small> · #{preview.task.id} {preview.unread?.preview}</small>}</span>
          : checksChanged ? <span>検証に変化 {checksChanged}件</span>
          : statuses ? <span>状態が変わった仕事 {statuses}件</span>
          : activeCount > 0 && <span>送信・返答待ち {activeCount}件</span>}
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
      {opened && <div className="update-list" key={filter}>
        {visible.map(({ task, active, labels, digest, check, version, latest, unread, missed, uncertain, delivery, transition, next }) => {
          const concern = verificationConcern(task);
          const repeated = repeatedFailure(task);
          const sameFailure = check && !check.recovered && repeated && repeated.label === check.label && checkHeadline(repeated) === concern;
          return <div key={task.id} className="update-row">
            <button type="button" className="update-ticket" aria-current={props.selectedId === task.id || undefined}
              onClick={() => onOpenTask(task.id)}>
              <strong>{(digest || check) && !opened.has(version) && "新着の変更 · "}#{task.id} {task.title}</strong>
              <span>{transition}{digest && digest.count > 1 && " · " + digest.count + "回"}{next && " · " + next}</span>
              {delivery > 0 && <span className="delivery-count">{[missed && `未送信 ${missed}件`,
                uncertain && `受信未確認 ${uncertain}件`, "自動再送なし"].filter(Boolean).join(" · ")}</span>}
              {active > 0 && <span>{labels.join(" · ")}</span>}
              {digest && latest && <span>{formatTime(latest.at)} · {latest.reason || "理由の記録なし"}</span>}
              {check && <span>{formatTime(check.at)} · {check.label} · {check.recovered ? "連続失敗後に正常終了" : "連続失敗を検出"}
                {sameFailure && ` · ${checkStatus(repeated)}${repeated.diagnosisAt ? " · 調査依頼済み" : ""}`}
                {check.failures + check.recoveries > 1 && `（期間中の連続失敗 ${check.failures}件・正常終了 ${check.recoveries}件）`}
              </span>}
              {concern && !sameFailure && <span>{concern}</span>}
              {digest && !concern && task.resolutionSummary && <span>{resolutionSummary(task)} · {task.resolutionSummary.latest}</span>}
              {unread && <span>返答 · {unread.preview}{Array.from(unread.preview).length >= 101 && "…"}</span>}
            </button>
          </div>;
        })}
      </div>}
      {opened && changes.length > 0 && <footer>
        <span>{filter !== "all" && "表示中の仕事のみ · "}返答の既読や操作の承認は含みません</span>
        {seen.length < changes.length && <button className="link-btn" type="button" onClick={() => setOpened(new Set([...opened, ...changes.map(i => i.version)]))}>
          新しい変更 {changes.length - seen.length}件も含める
        </button>}
        <button className="link-btn" type="button" disabled={!seen.length || pending}
          onClick={() => run(acknowledge)}>
          変更 {seen.length}件を確認済みにする
        </button>
      </footer>}
      {error && <p role="alert">{error}</p>}
    </details>
  );
}
