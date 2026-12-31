import { useId, useLayoutEffect, useRef, useState, type ChangeEvent, type KeyboardEvent, type RefObject } from "react";
import type { BelphClient, PstackCatalog } from "../api/client";

const prompts: Record<string, [string,string]> = {
  ketchup: ["進捗を要約", "前回からの変更と、残った作業を教えてください。"],
  why: ["判断の根拠", "今の方針を選んだ理由と、根拠にした記録を教えてください。"],
  "blast-radius": ["変更の影響範囲", "変更の影響が及ぶ機能と、未確認の範囲を教えてください。"],
  "in-your-own-words": ["目的と完了条件", "この仕事の目的と完了条件を教えてください。"],
  "no-prose": ["開発規約の検査方法を聞く", "この仕事で、どの開発規約を型や自動検査で守れますか？ 具体例を挙げてください。"],
  "show-me-your-work": ["作業の経緯", "ここまでの作業と、判断の理由を教えてください。"],
};

function suggestedQuestion(name: string) {
  return (prompts[name]?.[1] ?? "確認したことと、まだ調べていない点を教えてください。") + "変更や外部送信は不要です。";
}

function suggestions(catalog: PstackCatalog, query: string) {
  const terms = query.trim().toLowerCase().split(/\s+/);
  const options = [...catalog.guides, ...(catalog.playbooks ?? [])];
  const ids = Object.keys(prompts);
  const rank = (name: string) => ids.includes(name) ? ids.indexOf(name) : ids.length;
  return options.map(({name,when}) => ({
    name, label: prompts[name]?.[0] ?? when,
    search: [name,when,prompts[name]?.[0]].join(" ").toLowerCase(),
  })).filter(item => terms.every(term => item.search.includes(term)))
    .sort((a,b) => Number(b.name === terms[0]) - Number(a.name === terms[0]) || rank(a.name) - rank(b.name));
}

interface Menu {
  query: string;
  index: number;
  slash: boolean;
  catalog?: PstackCatalog;
  failed?: boolean;
}

type Entry = HTMLTextAreaElement | HTMLInputElement | HTMLButtonElement;

// 独立した検索と、書きかけの末尾での /検索 は同じ候補・宛先を使う。
export function useGuidePicker(client: BelphClient | undefined, box: RefObject<HTMLTextAreaElement | null>,
  draft: {text:string; guide?:string}, setText: (text:string, guide?:string) => void, disabled: boolean) {
  const [menu, setMenu] = useState<Menu>();
  const search = useRef<HTMLInputElement>(null);
  const results = useRef<HTMLDivElement>(null);
  const request = useRef(0);
  const id = useId();
  const open = !!client && !!menu && !disabled;
  const options = menu?.catalog ? suggestions(menu.catalog, menu.query) : [];
  const activeId = open && options[menu.index] ? id + "-" + menu.index : undefined;

  useLayoutEffect(() => {
    if (!open) return;
    if (!menu.slash) search.current?.focus({preventScroll:true});
    // 長い会話の末尾でも候補と入力欄を一緒に見せる。
    box.current?.form?.scrollIntoView?.({block:"nearest"});
  }, [box, open, menu?.slash, menu?.catalog]);

  useLayoutEffect(() => {
    if (activeId) results.current?.querySelector('[data-active=true]')?.scrollIntoView?.({block:"nearest"});
  }, [activeId]);

  function show(query: string, slash: boolean) {
    if (!client || disabled) return;
    if (menu) {
      setMenu({...menu, slash, query, index:0});
      return;
    }
    const turn = ++request.current;
    setMenu({query,index:0,slash});
    client.checkPstack().then(
      catalog => { if (turn === request.current) setMenu(current => current && {...current, catalog}); },
      () => { if (turn === request.current) setMenu(current => current && {...current, failed:true}); },
    );
  }
  function close() {
    ++request.current;
    setMenu(undefined);
    box.current?.focus({preventScroll:true});
  }
  function choose(name: string) {
    if (!open) return;
    const body = menu.slash ? draft.text.slice(0,-(menu.query.length+1)).trimEnd() : draft.text;
    const untouched = draft.guide && body === suggestedQuestion(draft.guide);
    setText(!body.trim() || untouched ? suggestedQuestion(name) : body, name);
    close();
  }
  function onChange(e: ChangeEvent<HTMLTextAreaElement>) {
    const { value, selectionStart } = e.target;
    setText(value);
    const slash = selectionStart === value.length && value.match(/(?:^|\s)\/([^/\s]*)$/u);
    if (slash) show(slash[1],true);
    else if (menu) close();
  }
  function onKeyDown(e: KeyboardEvent<Entry>) {
    if (!open || e.nativeEvent.isComposing || e.keyCode === 229) return false;
    if (!["Escape","ArrowDown","ArrowUp","Enter"].includes(e.key)) return false;
    e.preventDefault();
    if (e.key === "Escape") close();
    else if (e.key === "Enter") {
      if (!e.repeat && options[menu.index]) choose(options[menu.index].name);
    } else if (options.length) {
      const next = menu.index + (e.key === "ArrowDown" ? 1 : -1);
      setMenu({...menu,index:(next + options.length) % options.length});
    }
    return true;
  }

  const control = (client || draft.guide) && <section className="pstack-requests" onKeyDown={e => {
    if (open && e.key === "Escape" && !e.defaultPrevented && !e.nativeEvent.isComposing && e.keyCode !== 229) {
      e.preventDefault();
      close();
    }
  }}>
    <header>
      {client && <button type="button" className="guide-trigger" disabled={disabled}
        aria-expanded={open} onClick={() => open ? close() : show("",false)}>
        <span aria-hidden="true">/</span>{draft.guide ? prompts[draft.guide]?.[0] ?? "指定手順" : "pstack の手順"}
        {draft.guide && <small>{draft.guide}</small>}
      </button>}
      {draft.guide && <>
        {!client && <span role="alert">指定手順 · {draft.guide} は現在使えません。</span>}
        <button type="button" className="link-btn" disabled={disabled} onClick={() => {
          setText(draft.text, "");
          close();
        }}>手順指定を解除</button>
      </>}
    </header>
    {open && <section className="guide-menu" aria-label="手順の候補">
      {!menu.slash && <input ref={search} type="search" aria-label="pstack の手順を検索" placeholder="名前や用途で検索"
        value={menu.query} onChange={e => show(e.target.value,false)} onKeyDown={onKeyDown}
        aria-controls={id} aria-activedescendant={activeId} />}
      <div className="pstack-results" id={id} ref={results}>
        {menu.failed ? <p role="alert">手順を読み込めません。設定で pstack を確認してください。</p>
          : !menu.catalog ? <p role="status">手順を確認中…</p>
          : !options.length && <p role="status">{menu.query ? "該当する手順がありません。" : "質問に使える手順が見つかりません。"}</p>}
        {options.map(({ name,label }, i) => <button type="button" key={name} id={id+"-"+i}
          data-active={i === menu.index} onClick={() => choose(name)}>
          {label} <small>{name}</small>
        </button>)}
      </div>
    </section>}
  </section>;
  return {control, open, onChange, onKeyDown, activeId: menu?.slash ? activeId : undefined,
    listId: open && menu.slash ? id : undefined};
}
