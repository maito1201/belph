import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import type { BelphClient } from "../api/client";
import type { AutomationRun, Workflow, WorkflowNode } from "../api/types";
import { playbackOf, type Playback } from "./runs";
import { curve, heightOf, inPoint, NODE_W, outPoint, type Specs } from "./workflowGraph";

interface Play extends Playback {
  key: number;
  error: boolean;
}

/** 光が消えるまでの余韻 */
const AFTERGLOW = 1300;

/** エンジンが流したことを、図の上の光にして出す。replay は、選んだ記録をもう一度流す */
export function useRunLight(client: BelphClient, wf: Workflow, specs: Specs, level: string) {
  const [plays, setPlays] = useState<Play[]>([]);
  const at = useRef({ wf, specs, level });
  useEffect(() => {
    at.current = { wf, specs, level };
  }, [wf, specs, level]);
  const key = useRef(0);
  const timers = useRef(new Set<ReturnType<typeof setTimeout>>());

  const play = useCallback((run: AutomationRun, skip = 0) => {
    const { wf, specs, level } = at.current;
    const pb = playbackOf(run, wf, specs, level, skip);
    if (!pb.nodes.length) return;
    const p: Play = { ...pb, key: ++key.current, error: run.state === "error" };
    setPlays((list) => [...list, p]);
    const t = setTimeout(() => {
      timers.current.delete(t);
      setPlays((list) => list.filter((x) => x !== p));
    }, pb.total + AFTERGLOW);
    timers.current.add(t);
  }, []);

  useEffect(() => {
    const pending = timers.current;
    // 途中まで流した回は、続きから流す
    const played = new Map<number, { round: string; steps: number }>();
    const off = client.listen("automation-run", ({ run, removed }) => {
      const before = [run.id, ...(removed === null ? [] : [removed])].map((id) => played.get(id)).find((p) => p?.round === run.lastAt);
      const skip = before?.steps ?? 0;
      if (removed !== null) played.delete(removed);
      played.set(run.id, { round: run.lastAt, steps: run.steps.length });
      if (run.steps.length > skip && !document.hidden) play(run, skip);
    });
    return () => {
      void off.then((f) => f());
      pending.forEach(clearTimeout);
      pending.clear();
    };
  }, [client, play]);

  const clear = useCallback(() => setPlays([]), []);
  return { plays, replay: play, clear };
}

export interface RunLightProps {
  plays: Play[];
  wf: Workflow;
  specs: Specs;
  here: WorkflowNode[];
}

/** 線を走る光と、届いたノードの輝き。操作は受けない */
export default function RunLight({ plays, wf, specs, here }: RunLightProps) {
  const find = (id: string) => here.find((n) => n.id === id);
  return (
    <div className="wf-light" aria-hidden="true">
      {plays.map((p) => (
        <div key={p.key} className={p.error ? "is-error" : undefined}>
          {p.wires.map(({ edge, at, dur }) => {
            const a = find(edge.from);
            const b = find(edge.to);
            if (!a || !b) return null;
            const o = outPoint(wf, a, edge.port, specs);
            const i = inPoint(wf, b, edge.toPort, specs);
            const d = curve(o.x, o.y, i.x, i.y);
            const time = { "--at": `${at}ms`, "--dur": `${dur}ms` } as CSSProperties;
            return (
              <div key={`${edge.from}:${edge.port}:${edge.to}:${edge.toPort}`} style={time}>
                <svg className="wf-comet">
                  <path d={d} pathLength={100} />
                  <path d={d} pathLength={100} />
                </svg>
                <span className="wf-spark" style={{ offsetPath: `path("${d}")` }} />
              </div>
            );
          })}
          {p.nodes.map(({ id, at }) => {
            const n = find(id);
            return n && <span key={id} className="wf-halo" style={{ left: n.x, top: n.y, width: NODE_W, height: heightOf(wf, n, specs), "--at": `${at}ms` } as CSSProperties} />;
          })}
        </div>
      ))}
    </div>
  );
}
