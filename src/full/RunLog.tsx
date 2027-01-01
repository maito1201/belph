import { ChevronDown, ChevronRight, CircleAlert, CircleCheck, CircleSlash, CornerDownRight } from "lucide-react";
import { useEffect, useRef, useState, type CSSProperties } from "react";
import type { AutomationRun, Workflow } from "../api/types";
import { elapsed, formatElapsed, lineOf, RUN_LABEL, shortName, stepText, stopsOf, type Line, type Stop } from "./runs";
import { reducedMotion } from "./onboarding/viewTransition";
import type { Specs } from "./workflowGraph";
import "./run-log.css";

const pad = (n: number) => String(n).padStart(2, "0");
/** 今日なら時:分:秒、前の日なら月/日 時:分 */
function clock(iso: string, now: number): string {
  const d = new Date(iso);
  const hm = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  return d.toDateString() === new Date(now).toDateString() ? `${hm}:${pad(d.getSeconds())}` : `${d.getMonth() + 1}/${d.getDate()} ${hm}`;
}

/** 1秒ごとに進む今の時刻。動いていない時は進めない */
function useNow(running: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!running) return;
    const tick = () => setNow(Date.now());
    const t = setInterval(tick, 1000);
    return () => clearInterval(t);
  }, [running]);
  return now;
}

function Mark({ state }: { state: AutomationRun["state"] }) {
  if (state === "running") return <span className="rl-orb" aria-hidden="true" />;
  if (state === "error") return <CircleAlert className="rl-err" width={13} height={13} aria-hidden="true" />;
  if (state === "stopped") return <CircleSlash className="rl-stop" width={13} height={13} aria-hidden="true" />;
  if (state === "done") return <CircleCheck width={13} height={13} aria-hidden="true" />;
  return <span className={`rl-dot is-${state}`} aria-hidden="true" />;
}

export interface RunLogProps {
  list: AutomationRun[];
  wf: Workflow;
  specs: Specs;
  /** 今見ている階層（最上位は空文字）と、その名前 */
  level: string;
  name: string;
  autopilot: boolean;
  error: string | null;
  loading: boolean;
  open: boolean;
  onToggle(): void;
  selected: number | null;
  onSelect(run: AutomationRun | null): void;
  /** ポインタを動かして指した記録。図の通り道を光らせる。行の方が動いてポインタの下に来ただけでは呼ばない */
  onHover(run: AutomationRun | null): void;
  /** 通ったファンクションの中へ、この記録を選んだまま入る */
  onEnter(id: string): void;
}

/** 今見ている階層の、直近の実行の記録。図の下に置き、選ぶと図の上でその道をたどり直す */
export default function RunLog({ list, wf, specs, level, name, autopilot, error, loading, open, onToggle, selected, onSelect, onHover, onEnter }: RunLogProps) {
  const running = list.filter((r) => r.state === "running").length;
  const now = useNow(running > 0);
  return (
    <section className={`runlog${open ? "" : " is-closed"}`} aria-label={`${name}の実行ログ`}>
      <header className="rl-head">
        <button type="button" className="rl-toggle" aria-expanded={open} onClick={onToggle}>
          <ChevronDown width={14} height={14} aria-hidden="true" />
          実行ログ
        </button>
        <span key={level} className="rl-scope">{name}</span>
        {list.length > 0 && <span className="rl-cap num">{list.length}件</span>}
        <span className="rl-sum" role="status">
          {running > 0 ? (
            <>
              <span className="rl-orb" aria-hidden="true" />
              {running}件が実行中
            </>
          ) : !autopilot ? "自動実行が OFF なので止まっています" : list.length ? "待機中" : null}
        </span>
      </header>
      {open && (
        <ol className="rl-list" key={level} onPointerLeave={() => onHover(null)}>
          {list.map((run, index) => {
            const stops = stopsOf(run, wf, specs, level);
            const line = lineOf(run, stops.flatMap((s) => s.steps));
            const isOpen = selected === run.id;
            // ほかの階層では何かを動かしたが、ここでは通っただけの実行
            const idle = run.state === "done" && run.source === "flow" && !stops.some((s) => s.steps.some((x) => x.acted));
            const state = idle ? "quiet" : run.state;
            // 展開したら最新の操作は時刻の付いた履歴に譲る。実行結果は見出しに一度だけ残す。
            const inHistory = isOpen && run.acts.length > 0 && run.acts[run.acts.length - 1].text === line.text;
            const summary = !inHistory && line.text !== RUN_LABEL[state] && line.text !== line.title ? line.text : "";
            return (
              <li key={run.id} style={{ "--i": Math.min(index, 12) } as CSSProperties} className={`rl-item is-${state}${isOpen ? " is-open" : ""}`} onPointerMove={() => onHover(run)}>
                <div className="rl-grow">
                  <button type="button" className="rl-row" aria-expanded={isOpen} onClick={() => onSelect(isOpen ? null : run)}>
                    <span className="rl-mark">
                      <Mark state={state} />
                      {RUN_LABEL[state]}
                    </span>
                    <span className="rl-what">
                      <b>{line.title}</b>
                      {summary && <span key={state === "running" ? summary : ""} className="rl-text">{summary}</span>}
                      {line.items.length > 0 && <span className="rl-items">{line.items.join("、")}</span>}
                    </span>
                    <time className="rl-time num" dateTime={run.lastAt}>
                      {clock(run.lastAt, now)}
                    </time>
                    <span className="rl-len num">{run.repeats > 1 ? `${run.repeats.toLocaleString()}回` : formatElapsed(elapsed(run, now))}</span>
                    <ChevronRight className="rl-chev" width={13} height={13} aria-hidden="true" />
                  </button>
                  {isOpen && <Detail run={run} line={line} stops={stops} now={now} onEnter={onEnter} />}
                </div>
              </li>
            );
          })}
          {list.length === 0 && (
            <li className="rl-empty">{error ? `実行ログを読めませんでした: ${error}` : loading ? "読み込み中…" : "この階層に実行の記録はありません"}</li>
          )}
        </ol>
      )}
    </section>
  );
}

/** 左に示した工程名と見出しの結果は繰り返さず、中の工程やそのほかの結果だけを補う。 */
function stepSummary(stop: Stop, line: Line, showResults: boolean, first: boolean) {
  const last = stop.steps[stop.steps.length - 1];
  if (!showResults) {
    const name = shortName(last.name);
    return stop.isFunction && stop.name !== name && line.title !== name ? name : "";
  }
  if (!stop.isFunction) {
    if (last.result === line.text || stepText(last) === line.text) return "";
    return last.result || (first ? "開始" : "通過");
  }
  const outcomes = stop.steps.filter((x) => x.acted);
  return (outcomes.length ? outcomes : [last]).map(stepText).filter((t) => t !== line.text && t !== stop.name).join("、");
}

/** 選んだ記録の中身: 通ったノードごとの結果か、AI の動き */
function Detail({ run, line, stops, now, onEnter }: { run: AutomationRun; line: Line; stops: Stop[]; now: number; onEnter(id: string): void }) {
  const ref = useRef<HTMLDivElement>(null);
  // 選んだ記録の先頭をログ見出しの直下に置く。前の行の文字だけを残さない。
  useEffect(() => {
    // Promise を返すブラウザがあるので、effect の戻り値にしない
    const row = ref.current?.closest(".rl-item");
    void row?.scrollIntoView?.({ block: "start", behavior: reducedMotion() ? "auto" : "smooth" });
  }, []);
  const last = run.steps[run.steps.length - 1];
  const interrupted = run.state === "error" || run.state === "stopped";
  return (
    <div className="rl-detail" ref={ref}>
      {stops.length > 0 && (
        <ol className="rl-steps">
          {stops.map((s, i) => {
            const own = s.steps[s.steps.length - 1];
            const end = s.steps.includes(last);
            const stepName = s.isFunction ? s.name : shortName(s.name);
            if (!s.isFunction && !end && own === run.steps[0] && !own.result && !own.items.length && stepName === line.title) return null;
            const text = stepSummary(s, line, run.source === "flow" && !(interrupted && end), i === 0 && own === run.steps[0]);
            const items = own.items.filter((item) => !line.items.includes(item) && item !== line.title);
            return (
              <li key={s.id} className={end ? "is-end" : s.steps.some((x) => x.acted) ? "is-acted" : ""}>
                <span className="rl-step-name">{stepName}</span>
                {text && <span className="rl-step-text">{text}</span>}
                {!s.isFunction && items.length > 0 && (
                  <span className="rl-items">
                    {items.join("、")}
                    {own.count > own.items.length && ` ほか${own.count - own.items.length}件`}
                  </span>
                )}
                {s.isFunction && (
                  <button type="button" className="rl-in" onClick={() => onEnter(s.id)}>
                    <CornerDownRight width={12} height={12} aria-hidden="true" />
                    中のログを見る
                  </button>
                )}
              </li>
            );
          })}
        </ol>
      )}
      {!stops.some((s) => s.steps.includes(last)) && last.name !== line.title && <p className="rl-note">最後の記録 {shortName(last.name)}</p>}
      {run.acts.length > 0 && (
        <ol className="rl-acts">
          {run.acts.map((a, i) => (
            <li key={`${a.at}-${i}`}>
              <time className="num">{clock(a.at, now)}</time>
              <span>{a.text}</span>
            </li>
          ))}
        </ol>
      )}
      {run.repeats > 1 && (
        <p className="rl-note num">
          {clock(run.startedAt, now)} から {run.repeats.toLocaleString()}回見回って、何も起きていません
        </p>
      )}
    </div>
  );
}
