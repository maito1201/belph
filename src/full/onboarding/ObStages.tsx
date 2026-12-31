import { ChevronDown, ChevronUp, Trash2 } from "lucide-react";
import { Fragment, useEffect, useRef, useState, type CSSProperties, type FocusEvent, type KeyboardEvent, type ReactNode } from "react";
import type { PhaseRule } from "../../api/types";
import "../dev.css";
import "../pr.css";
import ObTicket from "./ObTicket";
import { reducedMotion } from "./viewTransition";
import "./ob-stages.css";
import type { Change, ObStagesProps } from "./types";

type StageChange = Extract<Change, { kind: "stage" | "item" }>;

/** 印を付ける変更の1つ。before は変わる前のその段階（この画面を開く前の変更と、足した段階には無い） */
interface Mark {
  change: StageChange;
  before?: PhaseRule;
}

interface Marks {
  /** 最後に描いた型。次の変更が届いた時に「変わる前」として使う */
  rules: PhaseRule[];
  marks: Map<string, Mark>;
  /** いま書いて見せている変更。次の変更が届くか、利用者がタブを選ぶと、書き終えた姿になる */
  live: Set<string>;
}

const keyOf = (c: StageChange) => (c.kind === "stage" ? `stage:${c.phase}:${c.field}` : `item:${c.phase}:${c.id}`);
const shown = (changed: Change[]) =>
  changed.filter((c): c is StageChange => (c.kind === "stage" && c.field !== "removed") || (c.kind === "item" && c.op !== "removed"));
const linesOf = (text: string) =>
  text
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);
const delay = (d: number, dur?: number) => ({ "--d": `${Math.round(d)}ms`, ...(dur === undefined ? {} : { "--dur": `${Math.round(dur)}ms` }) }) as CSSProperties;

/** 変えた所に付ける点 */
const Edited = ({ label = "足した行", at }: { label?: string; at?: number }) => (
  <span className="settings-edited" aria-label={label} {...(at === undefined ? {} : { "data-in": "fade", style: delay(at) })}>
    ●
  </span>
);

/** 文を1字ずつ組む。英数字の並びは途中で折り返さない。end は書き終える時刻 */
function typed(text: string, start: number, per: number): { node: ReactNode; end: number } {
  let n = 0;
  const node = text
    .split(/([\x21-\x7e]+)/)
    .filter(Boolean)
    .map((part, p) => {
      const chars = [...part].map((c) => {
        const i = n++;
        return (
          <span key={i} className="ob-ch" style={delay(start + i * per)}>
            {c}
          </span>
        );
      });
      return /^[\x21-\x7e]/.test(part) ? (
        <span key={p} className="ob-w">
          {chars}
        </span>
      ) : (
        <Fragment key={p}>{chars}</Fragment>
      );
    });
  return { node, end: start + n * per };
}

/** 変更ごとに、変わる前の段階と、いま書いて見せるかどうかを覚える */
function useMarks(rules: PhaseRule[], changed: Change[]) {
  const now = shown(changed);
  const [state, setState] = useState<Marks>(() => ({
    rules,
    marks: new Map(now.map((c) => [keyOf(c), { change: c }])),
    live: new Set(now.map(keyOf)),
  }));
  const keys = now.map(keyOf);
  if (rules !== state.rules || keys.length !== state.marks.size || keys.some((k) => !state.marks.has(k))) {
    const fresh = keys.filter((k) => !state.marks.has(k));
    setState({
      rules,
      marks: new Map(now.map((c) => [keyOf(c), state.marks.get(keyOf(c)) ?? { change: c, before: state.rules.find((r) => r.phase === c.phase) }])),
      live: new Set(fresh.length > 0 ? fresh : keys.filter((k) => state.live.has(k))),
    });
  }
  return { marks: state.marks, live: state.live, settle: () => setState((s) => ({ ...s, live: new Set() })) };
}

/** 聞いている場所（data-ans）に直接書いた行を、回答として送る。⌘/Ctrl+Enter か、そこを離れた時 */
function useWritten(asking: boolean, onAnswer: (text: string) => void) {
  const sent = useRef("");
  // 書く場所が出直した時（送信に失敗して、あなたの番に戻った時など）は、同じ文をもう1度送れる
  useEffect(() => {
    if (asking) sent.current = "";
  }, [asking]);
  const send = (root: HTMLElement) => {
    const text = [...root.querySelectorAll("[data-ans]")].flatMap((el) => linesOf(el.textContent ?? "")).join(" / ");
    if (!text || text === sent.current) return false;
    sent.current = text;
    onAnswer(text);
    return true;
  };
  return {
    onKeyDown: (e: KeyboardEvent<HTMLElement>) => {
      if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && !e.nativeEvent.isComposing && send(e.currentTarget)) e.preventDefault();
    },
    // ボタンへ移った時は、そのボタンの操作に任せる（回答候補を押した時に、二重に送らない）
    onBlur: (e: FocusEvent<HTMLElement>) => {
      const to = e.relatedTarget as Element | null;
      if (to && (to.closest("button") || e.currentTarget.contains(to))) return;
      send(e.currentTarget);
    },
  };
}

/** 項目の並べ替えと削除。ここでは対話で変えるので、押せない */
const Order = ({ i }: { i: number }) => (
  <span className="prc-order">
    <button type="button" className="icon-btn" aria-label={`項目${i}を上へ`} disabled>
      <ChevronUp aria-hidden="true" />
    </button>
    <button type="button" className="icon-btn" aria-label={`項目${i}を下へ`} disabled>
      <ChevronDown aria-hidden="true" />
    </button>
    <button type="button" className="icon-btn" aria-label={`項目${i}を消す`} disabled>
      <Trash2 aria-hidden="true" />
    </button>
  </span>
);

/** 文章の欄の行。変わる前に無かった行を、足した行として示す。どの行か分からない時は unknown */
interface FieldView {
  lines: ReactNode[];
  unknown: boolean;
}

/** 受け入れ要件の1項目の、描く中身 */
interface ItemView {
  id: string;
  enabled: boolean;
  key: string;
  /** 書いている間だけ左に出る線 */
  line: ReactNode;
  title: ReactNode;
  how: ReactNode;
  edited: boolean;
  enter: { "data-in"?: string; style?: CSSProperties };
}

/** 開いている段階の中身を組む。書いて見せる変更は、上の欄から順に、前の文を書き終えてから次を書く */
function compose(rule: PhaseRule, marks: Map<string, Mark>, live: Set<string>): { workflow: FieldView; cautions: FieldView; items: ItemView[] } {
  let t = 200;

  const field = (name: "workflow" | "cautions"): FieldView => {
    const key = `stage:${rule.phase}:${name}`;
    const mark = marks.get(key);
    const old = mark?.before && new Set(linesOf(mark.before[name]));
    let found = false;
    const lines = linesOf(rule[name]).map((line, i) => {
      if (!old || old.has(line)) {
        return (
          <div key={i} className="ob-line">
            {line}
          </div>
        );
      }
      found = true;
      if (!live.has(key)) {
        return (
          <div key={i} className="ob-line">
            {line}
            <Edited />
          </div>
        );
      }
      const at = t;
      const r = typed(line, at, 18);
      t = r.end + 300;
      return (
        <div key={`${i}-live`} className="ob-line">
          <span className="ob-mark" style={delay(at - 200, r.end - at + 1000)} />
          {r.node}
          <Edited at={r.end - 80} />
        </div>
      );
    });
    return { lines, unknown: !!mark && !found };
  };

  const workflow = field("workflow");
  const cautions = field("cautions");
  const items = rule.acceptance.map((it): ItemView => {
    const key = `item:${rule.phase}:${it.id}`;
    const mark = marks.get(key);
    const view: ItemView = { id: it.id, enabled: it.enabled, key: it.id, line: null, title: it.title, how: it.how, edited: !!mark, enter: {} };
    if (!mark || !live.has(key)) return view;
    view.key = `${it.id}-live`;
    const at = t - 200;
    const before = mark.before?.acceptance.find((a) => a.id === it.id);
    if (mark.change.kind === "item" && mark.change.op === "added") {
      const a = typed(it.title, t + 100, 22);
      const b = typed(it.how, a.end + 150, 14);
      view.title = a.node;
      view.how = b.node;
      view.enter = { "data-in": "fade", style: delay(at) };
      view.line = <span className="ob-mark" style={delay(at, b.end - t + 1100)} />;
      t = b.end + 300;
    } else if (before && before.how !== it.how) {
      const r = typed(it.how, t + 300, 16);
      view.how = (
        <>
          <span className="ob-old" style={delay(at)}>
            {before.how}
          </span>
          {r.node}
        </>
      );
      view.line = <span className="ob-mark" style={delay(at, r.end - t + 1400)} />;
      t = r.end + 300;
    } else {
      view.line = <span className="ob-mark" style={delay(at, 1400)} />;
    }
    return view;
  });
  return { workflow, cautions, items };
}

/**
 * 段階の型を、対話の画面に描く。左に作業の流れと注意点、右に受け入れ要件。
 * 下書きは持たず、渡された rules をそのまま描く。変えるのはアシスタントで、利用者が直接書けるのは聞かれている場所（askField）だけ。
 * row を渡すと、段階を踏み終えてレビューへ進んだ仕事1件の行を上に出す（行のマスが、下のタブと同じ段階だと分かるように）。
 */
export default function ObStages({ rules, tab, changed, askField, hero, row, onTab, onAnswer }: ObStagesProps) {
  const { marks, live, settle } = useMarks(rules, changed);
  const written = useWritten(askField !== undefined, onAnswer);
  const slot = useRef<HTMLDivElement>(null);
  const target = useRef<HTMLLIElement>(null);
  // 開いている段階が消された時は、先頭を開く
  const rule: PhaseRule | undefined = rules.find((r) => r.phase === tab) ?? rules[0];
  const view = rule && compose(rule, marks, live);

  // 質問中は書き足す場所を優先し、それ以外では最後に変更した項目を見せる。
  const asking = askField === "acceptance";
  const liveItem = rule?.acceptance.filter((it) => live.has(`item:${rule.phase}:${it.id}`)).pop();
  const focus = !rule ? null : asking ? "ask" : askField === "cautions" ? "caution" : liveItem ? `item:${liveItem.id}` : null;
  const focusKey = focus && `${rule?.phase}:${focus}`;

  /** 主役でない物を薄く出す。主役の tabs は、タブの全部 */
  const dim = (k: string) => (hero && !hero.includes(k) && !(k.startsWith("tab:") && hero.includes("tabs")) ? " ob-dim" : "");

  const items = (view?.items ?? []).map((v, i) => (
    <li
      key={v.key}
      ref={focus === `item:${v.id}` ? target : undefined}
      className={`prc-item${v.enabled ? "" : " is-off"}${dim(`i${i}`)}`}
      data-k={`i${i}`}
      {...v.enter}
    >
      {v.line}
      <div className="prc-row">
        <span className="prc-index num">{i + 1}</span>
        <div className="prc-input prc-title" role="textbox" aria-readonly="true" aria-label={`項目${i + 1}の名前`}>
          {v.title}
        </div>
        {v.edited && <Edited />}
        <label className="prc-enabled">
          <input type="checkbox" checked={v.enabled} disabled readOnly />
          有効
        </label>
        <Order i={i + 1} />
      </div>
      <div className="prc-input prc-how ob-area" role="textbox" aria-readonly="true" aria-label={`項目${i + 1}の確かめ方`}>
        {v.how}
      </div>
    </li>
  ));

  // 変えた項目と、書き足す場所を、見える位置へ送る（項目が多い段階では、下に隠れている）
  useEffect(() => {
    if (!focusKey) return;
    const field = focus === "caution" ? slot.current?.closest(".phr-field") : target.current;
    field?.scrollIntoView({ block: "nearest", behavior: askField || reducedMotion() ? "instant" : "smooth" });
  }, [focus, focusKey, askField]);

  const touched = (phase: string) => [...marks.values()].some((m) => m.change.phase === phase);
  const n = items.length + 1;

  return (
    <div className="ob-center">
      <div className="ob-pos ob-stack">
        {row && (
          // 消えていく間は場所を取らない（下の段階の型が動かない）
          <div className={`ob-w760${row === "out" ? " is-out" : ""}`} data-in={row === "out" ? "out" : "in"}>
            <ObTicket rules={rules} n={3} line={null} dim={dim} />
          </div>
        )}
        <div className="dev ob-w1040">
          <section className="prc" aria-label="段階の型">
            <div className="phr-tabs" role="tablist" aria-label="段階の型">
              {rules.map((r) => {
                const enabled = r.acceptance.filter((a) => a.enabled).length;
                return (
                  <button
                    key={r.phase}
                    type="button"
                    role="tab"
                    id={`ob-stg-tab-${r.phase}`}
                    aria-selected={r.phase === rule?.phase}
                    aria-controls="ob-stg-panel"
                    className={`phr-tab${dim(`tab:${r.phase}`)}`}
                    data-k={`tab:${r.phase}`}
                    onClick={() => {
                      settle();
                      onTab(r.phase);
                    }}
                  >
                    {r.label || r.phase}
                    <span className="phr-tab-count num" aria-label={`受け入れ要件 ${enabled}件`}>
                      {enabled}
                    </span>
                    {touched(r.phase) && <Edited label="変えた段階" />}
                  </button>
                );
              })}
            </div>
            <div className={`ob-rule${dim("rule")}`} data-k="rule" />
            {rule && view && (
              <div id="ob-stg-panel" role="tabpanel" aria-labelledby={`ob-stg-tab-${rule.phase}`} className="phr-panel ob-stg">
                <div className="ob-stgcol">
                  <div className={`phr-field${dim("flow")}`} data-k="flow">
                    <span>
                      作業フローの基本
                      {view.workflow.unknown && <Edited label="変えた欄" />}
                    </span>
                    <div className="prc-input ob-area" role="textbox" aria-readonly="true" aria-multiline="true" aria-label={`${rule.label}の作業フローの基本`}>
                      {view.workflow.lines}
                    </div>
                  </div>
                  {/* 聞いている間は、欄のどこを押しても、書き足す行にカーソルを置く */}
                  <div
                    className={`phr-field${dim("caution")}`}
                    data-k="caution"
                    {...(askField === "cautions" ? { ...written, onClick: () => slot.current?.focus() } : {})}
                  >
                    {askField === "cautions" && <span className="ob-mark is-ask" />}
                    <span>
                      注意点
                      {view.cautions.unknown && <Edited label="変えた欄" />}
                    </span>
                    <div className="prc-input ob-area" role="textbox" aria-readonly="true" aria-multiline="true" aria-label={`${rule.label}の注意点`}>
                      {view.cautions.lines}
                      {askField === "cautions" && (
                        <div
                          ref={slot}
                          className="ob-line"
                          role="textbox"
                          aria-multiline="true"
                          aria-label={`${rule.label}の注意点に足す行`}
                          aria-placeholder="守ってほしいこと"
                          contentEditable="plaintext-only"
                          spellCheck={false}
                          data-ans=""
                        />
                      )}
                    </div>
                  </div>
                </div>
                <div className="ob-stgcol">
                  <h3 className={`phr-sub${dim("ihead")}`} data-k="ihead">
                    受け入れ要件
                  </h3>
                  {items.length === 0 && !asking && <p className="prc-note">なし（この段階は確かめずに次へ進みます）</p>}
                  <ol className="prc-items">
                    {items}
                    {asking && (
                      <li ref={focus === "ask" ? target : undefined} className={`prc-item${dim(`i${items.length}`)}`} data-k={`i${items.length}`} data-in="fade" {...written}>
                        <span className="ob-mark is-ask" />
                        <div className="prc-row">
                          <span className="prc-index num">{n}</span>
                          <div
                            className="prc-input prc-title"
                            role="textbox"
                            aria-label={`項目${n}の名前`}
                            aria-placeholder="満たす条件"
                            contentEditable="plaintext-only"
                            spellCheck={false}
                            data-ans=""
                          />
                          <label className="prc-enabled">
                            <input type="checkbox" checked disabled readOnly />
                            有効
                          </label>
                          <Order i={n} />
                        </div>
                        <div
                          className="prc-input prc-how ob-area"
                          role="textbox"
                          aria-multiline="true"
                          aria-label={`項目${n}の確かめ方`}
                          aria-placeholder="確かめ方"
                          contentEditable="plaintext-only"
                          spellCheck={false}
                          data-ans=""
                        />
                      </li>
                    )}
                  </ol>
                </div>
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
