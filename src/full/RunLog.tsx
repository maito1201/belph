import { ChevronDown, ChevronRight, CircleAlert, CircleSlash, CornerDownRight } from "lucide-react";
import { useEffect, useRef, useState, type CSSProperties } from "react";
import type { AutomationRun, Workflow } from "../api/types";
import { elapsed, formatElapsed, lineOf, RUNS_SHOWN, runsOf, shortName, stepText, stopsOf, type Stop } from "./runs";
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
  return <span className={`rl-dot is-${state}`} aria-hidden="true" />;
}

const STATE_LABEL: Record<AutomationRun["state"], string> = { running: "実行中", done: "完了", quiet: "変わりなし", error: "エラー", stopped: "中断" };

export interface RunLogProps {
  runs: AutomationRun[];
  wf: Workflow;
  specs: Specs;
  /** 今見ている階層（最上位は空文字）と、その名前 */
  level: string;
  name: string;
  autopilot: boolean;
  error: string | null;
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
export default function RunLog({ runs, wf, specs, level, name, autopilot, error, open, onToggle, selected, onSelect, onHover, onEnter }: RunLogProps) {
  const list = runsOf(runs, level);
  const running = list.filter((r) => r.state === "running").length;
  const now = useNow(running > 0);
  return (
    <section className={`runlog${open ? "" : " is-closed"}`} aria-label={`${name}の実行ログ`}>
      <header className="rl-head">
        <button type="button" className="rl-toggle" aria-expanded={open} onClick={onToggle}>
          <ChevronDown width={14} height={14} aria-hidden="true" />
          実行ログ
        </button>
        <span key={level} className="rl-scope">
          {name}
        </span>
        <span className="rl-sum" role="status">
          {!autopilot ? (
            "自動実行が OFF なので止まっています"
          ) : running > 0 ? (
            <>
              <span className="rl-orb" aria-hidden="true" />
              {running}件が実行中
            </>
          ) : (
            "待機中"
          )}
        </span>
        <span className="rl-cap num">{list.length > 0 && `直近 ${list.length}件`}</span>
      </header>
      {open && (
        <ol className="rl-list" key={level} onPointerLeave={() => onHover(null)}>
          {list.map((run, i) => {
            const stops = stopsOf(run, wf, specs, level);
            const line = lineOf(run, stops.flatMap((s) => s.steps));
            const isOpen = selected === run.id;
            // ほかの階層では何かを動かしたが、ここでは通っただけの実行
            const idle = run.state === "done" && run.source === "flow" && !stops.some((s) => s.steps.some((x) => x.acted));
            return (
              <li key={run.id} className={`rl-item is-${run.state}${isOpen ? " is-open" : ""}`} style={{ "--i": Math.min(i, 12) } as CSSProperties} onPointerMove={() => onHover(run)}>
                <div className="rl-grow">
                  <button type="button" className="rl-row" aria-expanded={isOpen} onClick={() => onSelect(isOpen ? null : run)}>
                    <span className="rl-mark" title={idle ? "ここでは動かした物なし" : STATE_LABEL[run.state]}>
                      <Mark state={idle ? "quiet" : run.state} />
                    </span>
                    <time className="rl-time num" dateTime={run.lastAt}>
                      {clock(run.lastAt, now)}
                    </time>
                    <span className="rl-what">
                      <b>{line.title}</b>
                      <span key={run.state === "running" ? line.text : ""} className="rl-text">
                        {line.text}
                      </span>
                      {line.items.length > 0 && <span className="rl-items">{line.items.join("、")}</span>}
                    </span>
                    <span className="rl-len num">{run.repeats > 1 ? `${run.repeats.toLocaleString()}回` : formatElapsed(elapsed(run, now))}</span>
                    <ChevronRight className="rl-chev" width={13} height={13} aria-hidden="true" />
                  </button>
                  {isOpen && <Detail run={run} stops={stops} now={now} onEnter={onEnter} />}
                </div>
              </li>
            );
          })}
          {list.length === 0 && (
            <li className="rl-empty">{error ? `実行ログを読めませんでした: ${error}` : `${name}はまだ動いていません。動くと、直近${RUNS_SHOWN}件がここに並びます`}</li>
          )}
        </ol>
      )}
    </section>
  );
}

/** 選んだ記録の中身: 通ったノードごとの結果か、AI の動き */
function Detail({ run, stops, now, onEnter }: { run: AutomationRun; stops: Stop[]; now: number; onEnter(id: string): void }) {
  const ref = useRef<HTMLDivElement>(null);
  // 下の端の行を開いても、中身が隠れないようにする
  useEffect(() => {
    // Promise を返すブラウザがあるので、effect の戻り値にしない
    void ref.current?.scrollIntoView?.({ block: "nearest", behavior: reducedMotion() ? "auto" : "smooth" });
  }, []);
  return (
    <div className="rl-detail" ref={ref}>
      {(run.source === "flow" || stops.some((s) => s.isFunction)) && (
        <ol className="rl-steps">
          {stops.map((s, i) => {
            const line = lineOf({ ...run, state: run.state === "quiet" ? "done" : run.state }, s.steps);
            const own = s.steps[s.steps.length - 1];
            const text = run.source !== "flow" ? line.text : s.isFunction ? s.steps.filter((x) => x.acted).map(stepText).join("、") || stepText(own) : own.result || (i === 0 ? "始まり" : "通った");
            return (
              <li key={s.id} className={s.steps.some((x) => x.acted) ? "is-acted" : ""}>
                <span className="rl-step-name">{s.isFunction ? s.name : shortName(s.name)}</span>
                <span className="rl-step-text">{text}</span>
                {!s.isFunction && own.items.length > 0 && (
                  <span className="rl-items">
                    {own.items.join("、")}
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
      {run.acts.length > 0 && (
        <ol className="rl-acts">
          {run.acts.map((a, i) => (
            <li key={`${a.at}-${i}`}>
              <time className="num">{clock(a.at, now)}</time>
              {a.text}
            </li>
          ))}
        </ol>
      )}
      {run.source !== "flow" && run.result && <p className="rl-result">{run.result}</p>}
      {run.repeats > 1 && (
        <p className="rl-note num">
          {clock(run.startedAt, now)} から {run.repeats.toLocaleString()}回見回って、何も起きていません
        </p>
      )}
    </div>
  );
}
