import { useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties, FocusEvent, KeyboardEvent, ReactNode, RefObject } from "react";
import type { ObDocProps } from "./types";
import "../full.css";
import "../pr.css";
import "../automation.css";
import "./ob-doc.css";

/** 業務の説明の節。未記入の節には例文を出す */
const SECTIONS: { heading: string; example: string }[] = [
  { heading: "## 役割", example: "Web サービスを開発するエンジニア" },
  { heading: "## タスクの出どころ", example: "GitHub で自分に割り当てられた Issue を見て、チケットを作る" },
  { heading: "## ルーチン", example: "毎朝 9:00 に、前日のエラーを確認する" },
  { heading: "## 任せてよいこと・任せないこと", example: "任せる: 実装とテスト / 任せない: リリース作業" },
  { heading: "## 作業ディレクトリ", example: "/Users/me/project/app" },
];

/** 場面が現れてから、文書を組み上げ始めるまでの時間（前の場面が消えるのを待つ） */
const BUILD_AT = 240;
/** 書き足す節の、最初の動きが始まる時刻 */
const WRITE_AT = 250;

const delay = (ms: number) => ({ "--d": `${Math.round(ms)}ms` }) as CSSProperties;
/** 動かす時だけ付ける属性 */
const din = (on: boolean, kind: "in" | "fade" | "out" | "rise", ms: number) => (on ? { "data-in": kind, style: delay(ms) } : {});
const cls = (...names: (string | false)[]) => names.filter(Boolean).join(" ");
/** 見出しの「## 」を外した名前。節は名前で比べる */
const nameOf = (heading: string) => heading.replace(/^#+\s*/, "").trim();
const linesIn = (text: string) =>
  text
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);

/** 「## 」見出しごとの行。最初の見出しより前の行は、名前の無い節になる */
function sectionsOf(text: string): Map<string, string[]> {
  const out = new Map<string, string[]>();
  let current = "";
  for (const line of linesIn(text)) {
    if (/^##\s/.test(line)) {
      current = nameOf(line);
      if (!out.has(current)) out.set(current, []);
    } else out.set(current, [...(out.get(current) ?? []), line]);
  }
  return out;
}

/** 文字を1つずつ現す。英数字の連なりは途中で折り返さない */
function typed(text: string, start: number, per: number): { nodes: ReactNode[]; end: number } {
  let i = 0;
  const nodes = text
    .split(/([\x21-\x7e]+)/)
    .filter(Boolean)
    .map((part, p) => {
      const chars = Array.from(part).map((c) => (
        <span key={i} className="ob-ch" style={delay(start + i++ * per)}>
          {c}
        </span>
      ));
      return /^[\x21-\x7e]/.test(part) ? (
        <span key={`w${p}`} className="ob-w">
          {chars}
        </span>
      ) : (
        chars
      );
    });
  return { nodes, end: start + i * per };
}

/** 直接書ける場所の今の行。印と、消えていく例文は行に数えない */
function linesOf(el: HTMLElement): string[] {
  const out = [""];
  const walk = (n: Node) => {
    if (n.nodeType === Node.TEXT_NODE) {
      // 素の文だけを書ける欄では、改行は文字のまま入る
      const [head, ...rest] = (n.textContent ?? "").split("\n");
      out[out.length - 1] += head;
      out.push(...rest);
      return;
    }
    if (!(n instanceof HTMLElement) || n.matches(".ob-mark, .settings-edited, .ob-old")) return;
    const breaks = n.tagName === "DIV" || n.tagName === "P" || n.tagName === "BR";
    if (breaks) out.push("");
    n.childNodes.forEach(walk);
    if (breaks) out.push("");
  };
  el.childNodes.forEach(walk);
  return out.map((l) => l.trim()).filter(Boolean);
}

/** 1つ前に出していた文。まだ変わっていなければ null */
function useBefore(text: string): string | null {
  const [seen, setSeen] = useState<{ text: string; before: string | null }>({ text, before: null });
  if (seen.text !== text) setSeen({ text, before: seen.text });
  return seen.before;
}

/** 聞いている場所に直接書いた行を、回答として送る。
 * 書かれた DOM は React の知らない形になるので、送った後と、書きかけのまま表示が変わる時は、gen を key にして作り直す */
function useWriting(asking: boolean, text: string, was: string[], onAnswer: (text: string) => void) {
  const sig = `${asking}\n${text}`;
  const [state, setState] = useState({ gen: 0, touched: false, sig });
  if (state.sig !== sig) setState({ gen: state.touched ? state.gen + 1 : state.gen, touched: false, sig });

  const send = (el: HTMLElement) => {
    const added = linesOf(el).filter((l) => !was.includes(l));
    if (!added.length) return false;
    setState((s) => ({ ...s, gen: s.gen + 1, touched: false }));
    onAnswer(added.join(" / "));
    return true;
  };
  const field = asking
    ? {
        // 貼り付けた文の書式や画像を、文書の中に描かせない
        contentEditable: "plaintext-only" as const,
        suppressContentEditableWarning: true,
        spellCheck: false,
        onInput: () => setState((s) => (s.touched ? s : { ...s, touched: true })),
        // ボタンへ移った時は、そのボタンの操作に任せる
        onBlur: (e: FocusEvent<HTMLElement>) => {
          const to = e.relatedTarget;
          if (to instanceof Element && (to.closest("button") || e.currentTarget.contains(to))) return;
          send(e.currentTarget);
        },
        onKeyDown: (e: KeyboardEvent<HTMLElement>) => {
          if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && send(e.currentTarget)) e.preventDefault();
        },
      }
    : {};
  return { gen: state.gen, field };
}

/** 行が足されて文書が上へ伸びる時、前からある物を跳ばさずに滑らせる。枠は上へ開く */
function useGlide(root: RefObject<HTMLElement | null>, on: boolean, text: string) {
  const tops = useRef(new Map<Element, number>());
  useLayoutEffect(() => {
    const el = root.current;
    if (!el) return;
    const before = tops.current;
    const now = new Map<Element, number>();
    for (const part of el.querySelectorAll<HTMLElement>("[data-k], [data-grow]")) {
      const top = part.getBoundingClientRect().top;
      now.set(part, top);
      const d = (before.get(part) ?? top) - top;
      if (!on || Math.abs(d) <= 0.5 || typeof part.animate !== "function") continue;
      const o = { duration: 320, easing: getComputedStyle(part).getPropertyValue("--ease").trim() || "ease" };
      if (!part.dataset.grow) part.animate([{ transform: `translateY(${d}px)` }, { transform: "none" }], o);
      else if (d > 0) part.animate([{ clipPath: `inset(${d}px 0 0 0)` }, { clipPath: "inset(0 0 0 0)" }], o);
    }
    tops.current = now;
  }, [root, on, text]);
}

const mark = (at: number, dur: number) => (
  <span key={`mark${at}`} className="ob-mark" contentEditable={false} style={{ ...delay(at), "--dur": `${Math.round(dur)}ms` } as CSSProperties} />
);
const askMark = (animate: boolean) => <span className="ob-mark is-ask" contentEditable={false} style={animate ? delay(0) : undefined} />;

/** 業務の説明。節ごとに、記入済みの文か例文を出す */
function ProfileDoc({ text, changed, askSection, animate, onAnswer }: ObDocProps) {
  const root = useRef<HTMLElement>(null);
  const before = useBefore(text);
  const now = sectionsOf(text);
  const was = before === null ? null : sectionsOf(before);
  const asked = askSection === undefined ? undefined : nameOf(askSection);
  const known = SECTIONS.map((s) => ({ name: nameOf(s.heading), heading: s.heading, example: s.example }));
  const extra = [...now.keys()].filter((n) => !known.some((k) => k.name === n)).map((n) => ({ name: n, heading: n && `## ${n}`, example: "" }));
  const all = [...extra.filter((s) => !s.name), ...known, ...extra.filter((s) => s.name)];
  const linesFor = (name: string) => now.get(name) ?? [];
  const askedLines = asked === undefined ? [] : linesFor(asked).length ? linesFor(asked) : known.filter((k) => k.name === asked).map((k) => k.example);
  const writing = useWriting(asked !== undefined, text, askedLines, onAnswer);
  useGlide(root, animate, text);

  /** この表示で書かれた節。場面が現れた時に変わっていた節も含む */
  const fresh = (name: string) =>
    changed.some((c) => c.kind === "profile" && nameOf(c.section) === name) &&
    (was === null || (was.get(name) ?? []).join("\n") !== linesFor(name).join("\n"));
  const hero = new Set(all.map((s) => s.name).filter((n) => n === asked || fresh(n)));
  const dim = (key: string) => hero.size > 0 && !hero.has(key) && "ob-dim";
  const build = animate && before === null && writing.gen === 0;
  const done = known.every((k) => linesFor(k.name).length > 0);

  let t = BUILD_AT + 420;
  let change = WRITE_AT;
  const secs = all.map((s, i) => {
    const lines = linesFor(s.name);
    const set = lines.length > 0;
    const isAsked = s.name === asked;
    const d = t;
    t += 70;
    let chip: ReactNode = null;
    let body: ReactNode;
    if (animate && fresh(s.name) && was !== null && !(was.get(s.name) ?? []).length) {
      // 例文が消えてから、同じ場所に1字ずつ書く
      const start = change;
      let end = start + 200;
      const rows = lines.map((line, j) => {
        const r = typed(line, end, 16);
        end = r.end + 80;
        return (
          <div key={`typed${j}:${line}`} className="ob-line">
            {r.nodes}
          </div>
        );
      });
      chip = s.example && (
        <span key="gone" className="wf-chip" aria-hidden="true" {...din(true, "out", start)}>
          例文
        </span>
      );
      body = [
        mark(start, end - start + 700),
        s.example && (
          <div key="old" className="ob-old" aria-hidden="true" style={delay(start)}>
            {s.example}
          </div>
        ),
        ...rows,
      ];
      change = end + 120;
    } else if (animate && fresh(s.name)) {
      body = [
        mark(change, 1400),
        ...lines.map((line, j) => (
          <div key={`new${j}:${line}`} className="ob-line">
            {line}
          </div>
        )),
      ];
      change += 160;
    } else if (set) {
      body = lines.map((line, j) => (
        <div key={j} className="ob-line" {...din(build, "in", d + 50)}>
          {line}
        </div>
      ));
    } else {
      body = (
        <div className="ob-line is-ghost" {...din(build, "in", d + 50)}>
          {s.example}
        </div>
      );
      chip = (
        <span className="wf-chip" {...din(build, "fade", d + 200)}>
          例文
        </span>
      );
    }
    return (
      <div key={s.name} className={cls("ob-sec", set && "is-set", dim(s.name))} data-k={`s${i}`}>
        {isAsked && askMark(animate)}
        {s.heading && (
          <div className="ob-h">
            <span {...din(build, "in", d)}>{s.heading}</span>
            {chip}
          </div>
        )}
        <div
          key={writing.gen}
          className="ob-body"
          {...(isAsked ? { role: "textbox", "aria-multiline": true, "aria-label": `${s.name}に書く`, ...writing.field } : {})}
        >
          {body}
        </div>
      </div>
    );
  });

  return (
    <div className={cls("ob-center", animate && "is-play")}>
      <section ref={root} className="settings-section ob-w760 ob-pos ob-docsec" aria-label="業務の説明">
        <h3 data-k="head" className={cls(dim("head"))} {...din(build, "in", BUILD_AT)}>
          業務の説明（work_profile）
        </h3>
        <p data-k="head" className={cls("settings-note", dim("head"))} {...din(build, "in", BUILD_AT + 70)}>
          収集役はこれだけを読んで、どこを見て何を拾うかを決めます。
        </p>
        <div className="prc-input settings-prompt ob-doc" data-grow="1" {...din(build, "rise", BUILD_AT + 160)}>
          {secs}
        </div>
        <div data-k="foot" className={cls("settings-actions", dim("foot"))} {...din(build, "fade", t + 200)}>
          <span className="settings-status" role="status" {...din(animate && done && before !== null, "fade", change + 300)}>
            {done ? "保存済み" : ""}
          </span>
          <button type="button" className="btn btn-primary btn-s" aria-label="業務の説明を保存" disabled>
            保存
          </button>
        </div>
      </section>
    </div>
  );
}

/** 実行役の自走方針。空なら既定の文を出す */
function PolicyDoc({ text, defaults, changed, askSection, animate, onAnswer }: ObDocProps) {
  const root = useRef<HTMLElement>(null);
  const shown = text.trim() ? text : defaults.autonomy;
  const before = useBefore(shown);
  const lines = linesIn(shown);
  const was = before === null ? null : linesIn(before);
  const asking = askSection !== undefined;
  const writing = useWriting(asking, shown, lines, onAnswer);
  useGlide(root, animate, shown);

  const edited = (line: string) => changed.some((c) => c.kind === "policy" && c.op === "added" && c.line.trim() === line);
  /** この表示で書かれた行 */
  const fresh = (line: string) => edited(line) && (was === null || !was.includes(line));
  const hero = new Set(lines.map((line, i) => ((asking && edited(line)) || fresh(line) ? `p${i}` : "")).filter(Boolean));
  const dim = (key: string) => hero.size > 0 && !hero.has(key) && "ob-dim";
  const build = animate && before === null && writing.gen === 0;
  const badge = (
    <span className="settings-edited" aria-label="足した行" contentEditable={false}>
      ●
    </span>
  );

  const rows = lines.map((line, i) => {
    const k = `p${i}`;
    if (animate && was !== null && fresh(line)) {
      const r = typed(line, 0, 6);
      return (
        <div key={`${k}:typed:${line}`} className={cls("ob-line", dim(k))} data-k={k}>
          {asking ? askMark(true) : mark(0, r.end + 800)}
          {r.nodes}
          <span {...din(true, "fade", r.end - 80)}>{badge}</span>
        </div>
      );
    }
    return (
      <div key={k} className={cls("ob-line", dim(k))} data-k={k} {...din(build, "in", BUILD_AT + 420 + i * 70)}>
        {asking && edited(line) && askMark(animate)}
        {line}
        {edited(line) && badge}
      </div>
    );
  });

  return (
    <div className={cls("ob-center", animate && "is-play")}>
      <section ref={root} className="settings-section ob-w760 ob-pos ob-docsec" aria-label="実行役の自走方針">
        <h3 data-k="head" className={cls(dim("head"))} {...din(build, "in", BUILD_AT)}>
          実行役の自走方針
        </h3>
        <div className="prompt-editor">
          <p data-k="head" className={cls("settings-note", dim("head"))} {...din(build, "in", BUILD_AT + 70)}>
            バックグラウンド・Claude Desktop の実行役に共通で渡す方針（承認を求めずに進める範囲と、人に回す基準）。
          </p>
          <div
            key={writing.gen}
            className="prc-input settings-prompt ob-doc"
            role="textbox"
            aria-multiline="true"
            aria-readonly={!asking}
            aria-label="実行役の自走方針のプロンプト"
            data-grow="1"
            {...din(build, "rise", BUILD_AT + 160)}
            {...writing.field}
          >
            {rows}
          </div>
          <div data-k="foot" className={cls("settings-actions", dim("foot"))} {...din(build, "fade", BUILD_AT + 1000)}>
            <button type="button" className="btn btn-ghost btn-s" disabled>
              既定に戻す
            </button>
            <span className="settings-status" role="status" />
            <button type="button" className="btn btn-primary btn-s" aria-label="プロンプトを保存" disabled>
              保存
            </button>
          </div>
        </div>
      </section>
    </div>
  );
}

/** 業務の説明と自走方針を、文書のまま見せる。変わった節と行に印を付け、聞いている場所には直接書ける。
 * 自走方針は、askSection を渡している間（空文字でよい）、文書の全体に書ける */
export default function ObDoc(props: ObDocProps) {
  return props.kind === "profile" ? <ProfileDoc {...props} /> : <PolicyDoc {...props} />;
}
