// 初期設定とパーソナライズ設定の対話の画面。上のステージに今の場面を出し、下の帯で対話を進める。
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type MouseEvent as ReactMouseEvent, type ReactNode } from "react";
import type { OnboardingStep, PersonalizeShow, Workflow } from "../../api/types";
import belphMark from "../../assets/belph-mark.png";
import BoardView from "../BoardView";
import { ReplyDrafts } from "../ReplyDrafts";
import { parentOf } from "../workflowGraph";
import { diffPersonalization } from "./diff";
import ObChat from "./ObChat";
import ObDoc from "./ObDoc";
import ObFlow from "./ObFlow";
import ObFour from "./ObFour";
import ObHand, { HandNavigation } from "./ObHand";
import ObStages from "./ObStages";
import type { ObFlowProps, ObScene, ObStagesProps, OnboardingProps, Personalization } from "./types";
import { useOnboarding } from "./useOnboarding";
import { reducedMotion } from "./viewTransition";
import "../full.css";
import "./onboarding.css";

/** 業務の説明で、問いごとに聞いている節 */
const ASK_SECTION: Partial<Record<OnboardingStep, string>> = {
  profile_role: "## 役割",
  profile_routine: "## ルーチン",
  profile_delegate: "## 任せてよいこと・任せないこと",
};

/** 場面で直す設定 */
const PART_OF: Partial<Record<ObScene, PersonalizeShow["part"]>> = { profile: "profile", policy: "autonomy", wf: "automation", stages: "stages" };

/** 手で直せる設定の画面と、章 */
const HAND_CHAPTER = { profile: 1, autonomy: 2, automation: 3, stages: 4 } as const;

/** 段階の型で、問いごとに聞いている欄 */
const ASK_FIELD: Partial<Record<OnboardingStep, ObStagesProps["askField"]>> = {
  stages_rules: "cautions",
  stages_examples: "acceptance",
};

/** オートメーションの拍ごとの、仕事1件が流れる例の進み具合。例を締める拍と、その後は、流し終えた姿 */
const PLAY: Record<string, ObFlowProps["play"]> = { "8": "none", "9": "tick", "9.5": "ticket", "10": "organize", "10.5": "execute", "12": "end" };

/** 段階の型を、左から順に開いて見せる拍 */
const TOUR_BEAT = "13.5";
/** 最初の段階を開くまでの時間と、次の段階へ移る間隔（ms） */
const TOUR_AT = 1700;
const TOUR_STEP = 1000;
/** 何も聞いていない時に開いておく段階 */
const HOME_TAB = "implementation";

/** 仕事1件の行を段階の型の上に置いて、行のマスとタブが同じ段階だと見せる拍 */
const ROW_BEAT = "13";
/** 行の次に進む段階。行のマスと、同じ名前のタブを一緒に明るくする */
const ROW_NEXT_TAB = "review";
/** 行とタブを明るくし始めるまでの時間（ms）。行が前の場面から動いてくる時と、新しく現れる時 */
const ROW_AT = { carried: 800, fresh: 1000 };
/** そこから、タブの並びを明るくするまで・項目を1つずつ明るくし始めるまで・項目の間隔 */
const ROW_TABS = 800;
const ROW_ITEMS = 960;
const ROW_ITEM_STEP = 160;
const ROW_KEYS = ["tmain", "tline", "tc0", "tc1"];
const LEAD_KEYS = ["tabs", "tc0", "ihead"];
/** 聞いている間、タブの並びを明るくする拍（どの段階を変えるかを聞く） */
const TABS_BEAT = "15.5";

/** 聞いているノードの階層を開くまでの時間と、開いてから先へ進むまでの時間（ms）。それまでは最上位の図のまま説明を聞く */
const OPEN_AT = 2700;
const OPEN_FOR = 400;

/** 前の場面が薄く消える時間（ms）。次の場面は、その後に現れる */
const EXIT = 240;
/** 変わった所の場面へ替わってから、変更を書いて見せるまでの時間（ms） */
const LEAD = EXIT + 600;
/** 前の場面から動いてくる物が、動く時間（ms） */
const CARRY = 360;

const cls = (...names: (string | false | undefined)[]) => names.filter(Boolean).join(" ");
const same = (a: Personalization, b: Personalization) => a.settings === b.settings && a.workflow === b.workflow;
const nodeIn = (wf: Workflow, id: string | undefined) => wf.nodes.find((n) => n.id === id);

interface Layer {
  key: string;
  className: string;
  body: ReactNode;
  /** 次の場面に替わる時に、薄く消える */
  fades: boolean;
}

/**
 * ステージの場面。場面が替わる時は、前の場面が薄く消えてから、次の場面が現れる。同じ場面が続く間は、中身だけが替わる。
 * carry の時は待たずに次の場面を重ね、両方の場面にある物（data-carry）を、前の位置から今の位置へ動かす。
 */
function Scenes({ layer, carry, still }: { layer: Layer; carry: boolean; still: boolean }) {
  const [cur, setCur] = useState(layer);
  const [exit, setExit] = useState<Layer | null>(null);
  // 前の場面が消えるのを待っている間は、次の場面を出さない
  const [waiting, setWaiting] = useState(false);
  const exitRef = useRef<HTMLDivElement>(null);
  const curRef = useRef<HTMLDivElement>(null);

  if (cur !== layer) {
    if (cur.key !== layer.key && !still) {
      if (exit?.key === layer.key) {
        // 消えかけの場面へ戻った。そのまま出し続ける
        setExit(null);
        setWaiting(false);
      } else if (!waiting && cur.fades) {
        setExit(cur);
        setWaiting(!carry);
      }
    }
    setCur(layer);
  }

  useEffect(() => {
    if (!exit) return;
    const timer = setTimeout(() => {
      setExit(null);
      setWaiting(false);
    }, EXIT);
    return () => clearTimeout(timer);
  }, [exit]);

  useLayoutEffect(() => {
    const from = exitRef.current?.querySelector<HTMLElement>("[data-carry]");
    const to = curRef.current?.querySelector<HTMLElement>("[data-carry]");
    if (!from || !to || typeof to.animate !== "function") return;
    const a = from.getBoundingClientRect();
    const b = to.getBoundingClientRect();
    from.style.visibility = "hidden";
    const easing = getComputedStyle(to).getPropertyValue("--ease").trim() || "ease";
    to.animate([{ transform: `translate(${a.left - b.left}px, ${a.top - b.top}px)` }, { transform: "none" }], { duration: CARRY, easing });
  }, [exit]);

  return (
    <>
      {exit && (
        <div key={exit.key} ref={exitRef} className={exit.className} data-exit="" inert>
          {exit.body}
        </div>
      )}
      {!waiting && (
        <div key={cur.key} ref={curRef} className={cur.className}>
          {layer.body}
        </div>
      )}
    </>
  );
}

export default function Onboarding({ snapshot, client, mode, streaming, onPreview, onFinish }: OnboardingProps) {
  // 初期設定は、完了を保存できてから画面を離れる。失敗した時は、この画面のまま帯に理由が出る
  const onDone = useCallback(async () => {
    if (mode === "setup") await client.finishOnboarding();
    onFinish();
  }, [client, mode, onFinish]);
  const ob = useOnboarding({ snapshot, client, mode, streaming, onDone });
  const { beat, scene, turn, moving, rest } = ob;
  const [still] = useState(reducedMotion);
  const defaults = snapshot.defaultAutoPrompts;

  /** 自走方針は、空なら既定の文を表示して比べる */
  const filled = (p: Personalization): Personalization => ({
    ...p,
    settings: { ...p.settings, autoPrompts: { autonomy: p.settings.autoPrompts.autonomy || defaults.autonomy } },
  });

  // 対話を始めた時の設定。変更の対話では、ここから変わった物を「決める4つ」に出す
  const [first] = useState(ob.shown);
  // 変わった所が無かった最後の設定
  const [quiet, setQuiet] = useState(ob.shown);
  if (ob.changed.length === 0 && !same(quiet, ob.shown)) setQuiet(ob.shown);

  // 利用者が選んだ段階。拍か場面が替わるまで開いておく
  const [picked, setPicked] = useState<{ beat: string; phase: string } | null>(null);
  const [tour, setTour] = useState({ beat: "", at: -1 });

  // 場面は、出ている間に届いた変更だけを書いて見せる。
  // 変わった所の場面へ替わった時は、替わる前の設定で先に描いてから、今の設定を渡す
  const [seen, setSeen] = useState<{ scene: ObScene; lead: boolean; carry: boolean }>({ scene, lead: false, carry: false });
  if (seen.scene !== scene) {
    // 図の下にあった仕事1件の行は、段階の型の上へ動いてくる
    setSeen({ scene, lead: mode === "edit" && ob.changed.length > 0 && !still, carry: mode === "setup" && seen.scene === "wf" && scene === "stages" });
    setPicked(null);
  }
  useEffect(() => {
    if (!seen.lead) return;
    const timer = setTimeout(() => setSeen((s) => ({ ...s, lead: false })), LEAD);
    return () => clearTimeout(timer);
  }, [seen]);
  const shown = seen.lead ? quiet : ob.shown;
  const changed = seen.lead ? [] : ob.changed;

  // 最後の拍は、これから使うふだんの画面を見せる
  const preview = scene === "board";
  useEffect(() => {
    if (!preview) return;
    onPreview(true);
    return () => onPreview(false);
  }, [preview, onPreview]);

  const rules = shown.settings.phaseRules;
  // 段階の型を左から順に開いて見せる。見せ終わるまで、先へ進めない
  const touring = scene === "stages" && beat.id === TOUR_BEAT;
  useEffect(() => {
    if (!touring || !moving) return;
    const timers = Array.from({ length: rules.length }, (_, at) => setTimeout(() => setTour({ beat: TOUR_BEAT, at }), TOUR_AT + at * TOUR_STEP));
    timers.push(setTimeout(rest, TOUR_AT + rules.length * TOUR_STEP));
    return () => {
      timers.forEach(clearTimeout);
      setTour({ beat: "", at: -1 });
    };
  }, [touring, moving, rules.length, rest]);

  // 仕事1件の行のマスと、同じ名前のタブを明るくしてから、タブの並びと、開いている段階の項目を1つずつ明るくする
  const rowing = mode === "setup" && scene === "stages" && beat.id === ROW_BEAT;
  const homeItems = (rules.find((r) => r.phase === HOME_TAB) ?? rules[0])?.acceptance.length ?? 0;
  const [rowStep, setRowStep] = useState(-1);
  const rowAt = seen.carry ? ROW_AT.carried : ROW_AT.fresh;
  useEffect(() => {
    if (!rowing || !moving) return;
    const timers = [setTimeout(() => setRowStep(0), rowAt), setTimeout(() => setRowStep(1), rowAt + ROW_TABS)];
    for (let i = 0; i < homeItems; i++) timers.push(setTimeout(() => setRowStep(i + 2), rowAt + ROW_ITEMS + i * ROW_ITEM_STEP));
    timers.push(setTimeout(rest, rowAt + ROW_ITEMS + Math.max(homeItems, 2) * ROW_ITEM_STEP));
    return () => {
      timers.forEach(clearTimeout);
      setRowStep(-1);
    };
  }, [rowing, moving, rowAt, homeItems, rest]);

  // 図は、説明を最上位の図のまま聞いてから、聞いているノードの階層を開く
  const direct = scene === "wf" && beat.directNode !== undefined;
  const [opened, setOpened] = useState<string | null>(null);
  useEffect(() => {
    if (!direct || !moving) return;
    const timers = [setTimeout(() => setOpened(beat.id), OPEN_AT), setTimeout(rest, OPEN_AT + OPEN_FOR)];
    return () => timers.forEach(clearTimeout);
  }, [direct, moving, beat.id, rest]);
  if (direct && !moving && opened !== beat.id) setOpened(beat.id);

  // 変わった段階。開いていた段階が変わっていれば、それを先に見せる
  const stagePhases = [...new Set(ob.changed.flatMap((c) => (c.kind === "stage" || c.kind === "item" ? [c.phase] : [])))]
    .filter((phase) => rules.some((r) => r.phase === phase))
    .sort((a, b) => Number(b === HOME_TAB) - Number(a === HOME_TAB));

  // 前の場面が消えるまでの間に、そこに残っている図が動きを終えても、今の場面の動きの終わりにしない
  const sceneNow = useRef(scene);
  useEffect(() => {
    sceneNow.current = scene;
  }, [scene]);
  const restFlow = useCallback(() => {
    if (sceneNow.current === "wf") rest();
  }, [rest]);

  // 対話の履歴や書きかけは useOnboarding に残す。編集時は対話の入力欄もキー操作も外す。
  if (ob.hand) {
    return (
      <main className="ob-main">
        <HandNavigation ob={ob} />
        <div className="ob-stage">
          <ObHand
            show={ob.hand}
            snapshot={snapshot}
            client={client}
            onOpen={(show) => (mode === "edit" ? ob.jump(show ? HAND_CHAPTER[show.part] : 0) : show ? ob.edit(show) : ob.closeHand())}
          />
        </div>
      </main>
    );
  }

  const stage = (): { free?: boolean; body: ReactNode } => {
    switch (scene) {
      case "hello":
        return {
          body: (
            <div className="ob-center">
              <div className="ob-pos ob-hello" data-k="mark">
                <span className="ob-glow" aria-hidden="true" />
                <img src={belphMark} width={72} height={72} alt="Belph" />
              </div>
            </div>
          ),
        };
      case "four":
        return {
          body: (
            <ObFour
              now={filled(shown)}
              catalog={snapshot.workflowCatalog}
              mode={mode}
              changed={diffPersonalization(filled(first), filled(shown))}
              onOpen={mode === "edit" ? (i) => ob.jump(i + 1) : undefined}
            />
          ),
        };
      case "profile":
      case "policy": {
        const asking = turn === "ask" && beat.scene === scene ? beat.ask : undefined;
        return {
          body: (
            <ObDoc
              kind={scene}
              text={scene === "profile" ? shown.settings.workProfile : shown.settings.autoPrompts.autonomy}
              defaults={defaults}
              changed={changed}
              // 自走方針は、文書のどこにでも書ける（節を持たない）
              askSection={asking && (scene === "profile" ? ASK_SECTION[asking.step] : "")}
              animate={!still}
              onAnswer={ob.answer}
            />
          ),
        };
      }
      case "wf": {
        const flow = { ...snapshot, workflow: shown.workflow, settings: shown.settings };
        const nodes = ob.changed.flatMap((c) => (c.kind === "node" ? [c] : []));
        // 足されたノードがあれば、それを見せる。無ければ、聞いているノードか、変わったノード
        const added = nodeIn(ob.shown.workflow, nodes.find((c) => c.op === "added")?.id);
        const asked = direct && opened === beat.id ? nodeIn(shown.workflow, beat.directNode) : undefined;
        const edited = mode === "edit" ? nodeIn(shown.workflow, nodes.find((c) => c.op === "changed")?.id) : undefined;
        const focus = added ?? asked ?? edited;
        // 消されたノードは、それがあった階層を見せる
        const removed = focus ? undefined : nodeIn(quiet.workflow, nodes.find((c) => c.op === "removed")?.id);
        // 線だけが外された時は、その線のあった階層を見せる
        const cut = focus || removed ? undefined : nodeIn(shown.workflow, ob.changed.flatMap((c) => (c.kind === "edge" && c.op === "removed" ? [c.from] : []))[0]);
        const level = focus ? parentOf(focus) : removed && nodeIn(shown.workflow, parentOf(removed)) ? parentOf(removed) : cut ? parentOf(cut) : "";
        return {
          body: (
            <ObFlow
              snapshot={flow}
              level={level}
              selected={focus?.id ?? null}
              changed={changed}
              play={mode === "edit" ? "none" : (PLAY[beat.id] ?? "loop")}
              directNode={turn === "ask" ? asked?.id : undefined}
              rest={!moving}
              bright={direct}
              onToggle={ob.toggleNode}
              onRest={restFlow}
            />
          ),
        };
      }
      case "stages": {
        const pick = picked?.beat === beat.id ? picked.phase : undefined;
        const edited = stagePhases[0];
        // 見せ終わった後は、最後の段階を開いておく
        const toured = !touring ? undefined : moving ? (tour.beat === beat.id ? rules[tour.at] : undefined) : rules[rules.length - 1];
        const tab = pick ?? edited ?? toured?.phase ?? HOME_TAB;
        const rule = rules.find((r) => r.phase === tab) ?? rules[0];
        const askField = beat.ask ? ASK_FIELD[beat.ask.step] : undefined;
        const items = (rule?.acceptance ?? []).map((_, i) => `i${i}`);
        /** 明るく出す物。利用者が段階を選んだ後は、全部 */
        const hero = (): string[] | null => {
          if (pick !== undefined || !rule) return null;
          if (rowing) {
            if (!moving) return [...LEAD_KEYS, ...items];
            if (rowStep < 0) return ROW_KEYS;
            if (rowStep === 0) return ["tc0", "tc1", `tab:${HOME_TAB}`, `tab:${ROW_NEXT_TAB}`];
            return [...LEAD_KEYS, ...items.slice(0, rowStep - 1)];
          }
          // 変わった所
          const marks = changed.flatMap((c) => {
            if (c.kind === "item" && c.phase === rule.phase && c.op !== "removed") return [`i${rule.acceptance.findIndex((a) => a.id === c.id)}`];
            if (c.kind === "stage" && c.phase === rule.phase) return c.field === "cautions" ? ["caution"] : c.field === "workflow" ? ["flow"] : [];
            return [];
          });
          if (stagePhases.includes(rule.phase)) return [`tab:${rule.phase}`, ...marks];
          // 聞いている場所
          if (askField === "cautions") return ["caution"];
          if (askField === "acceptance") return turn === "ask" ? [`i${items.length}`] : ["ihead", ...items];
          return beat.id === TABS_BEAT ? ["tabs"] : null;
        };
        return {
          free: pick !== undefined,
          body: (
            <ObStages
              rules={rules}
              tab={tab}
              changed={changed}
              askField={turn === "ask" ? askField : undefined}
              hero={hero()}
              row={rowing ? "in" : touring && moving ? "out" : undefined}
              onTab={(phase) => setPicked({ beat: beat.id, phase })}
              onAnswer={ob.answer}
            />
          ),
        };
      }
      case "board":
        // 仕事が集まる場所を見せるだけ。開く先（チケットの詳細）はこの画面に無いので、操作は受けない
        return {
          body: (
            <div className="board" inert>
              <ReplyDrafts tasks={snapshot.tasks} approvals={snapshot.approvals}>
                <BoardView snapshot={snapshot} checks={null} client={client} onOpenTask={() => {}} />
              </ReplyDrafts>
            </div>
          ),
        };
    }
  };
  const { free, body } = stage();

  // 場面の欄・ノード・ボタンを押したら、その設定を手で直せる画面に替える（段階は開いているタブ、図は押したノード）。
  // タブの切り替えと、聞いている場所に直接書く操作は、場面がそのまま受ける
  const part = PART_OF[scene];
  const onStageClick = (e: ReactMouseEvent<HTMLDivElement>) => {
    if (!part || !ob.canEdit) return;
    const at = e.target as HTMLElement;
    // 場面が自分で受ける操作（タブ、聞いている場所への記入、聞いているノードのスイッチ）は、そのまま通す
    if (at.closest('[role="tab"], [contenteditable="plaintext-only"], button:not(:disabled)')) return;
    const hit = at.closest<HTMLElement>(".prc-input, .settings-prompt, .ob-doc, .wf-node, .prc-row, .phr-field, input, select, li");
    if (!hit) return;
    const phase = e.currentTarget.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')?.id.replace("ob-stg-tab-", "");
    const node = at.closest<HTMLElement>("[data-node-id]")?.dataset.nodeId;
    ob.edit({ part, ...(part === "stages" && phase ? { phase } : {}), ...(part === "automation" && node ? { node } : {}) });
  };

  return (
    <main className="ob-main">
      <div className={cls("ob-stage", ob.leaving && "is-leaving", ob.canEdit && "can-edit")} onClick={onStageClick}>
        <Scenes
          layer={{ key: scene, className: cls("ob-scene", !still && "is-play", ob.intro && "is-intro", free && "is-free"), body, fades: !ob.intro }}
          carry={seen.carry}
          still={still}
        />
      </div>
      <ObChat ob={ob} chaptersInStage={mode === "edit" && scene === "four"} />
    </main>
  );
}
