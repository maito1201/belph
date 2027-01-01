import assert from "node:assert/strict";

// 画面が出た瞬間と撮影直前を両方見る。撮影時に演出を完了させても、
// 新しく操作できる項目を親のフェードや前画面が隠していた事実は残す。
export function watchOpening(selector) {
  const issues = new Set();
  function inspectEntry() {
    const nodes = document.querySelectorAll(selector);
    if (!nodes.length) return;
    observer.disconnect();
    // View Transition の画像が上に残っている間、DOM 上のボタン自体は不透明になり得る。
    for (const animation of document.getAnimations()) {
      const layer = animation.effect?.pseudoElement;
      if (layer?.startsWith("::view-transition-")) issues.add("画面の切り替え中に操作が有効 " + layer);
    }
    for (const node of nodes) {
      const label = node.id || node.querySelector("h3")?.textContent || selector;
      let opacity = 1;
      for (let el = node; el; el = el.parentElement) {
        opacity *= Number(getComputedStyle(el).opacity);
        for (const animation of el.getAnimations()) {
          const effect = animation.effect;
          if (effect.getTiming().delay > 0 || effect.getKeyframes().some(f => Number(f.opacity) < 0.99)) {
            issues.add("初期表示を待たせる演出 " + label);
          }
        }
      }
      if (opacity < 0.99 || !node.checkVisibility({visibilityProperty:true, opacityProperty:true})) {
        issues.add("初期表示で不透明度不足 " + label);
      }
    }
  }
  const observer = new MutationObserver(inspectEntry);
  observer.observe(document.body, {childList:true, subtree:true});
  window.openingIssues = () => {
    inspectEntry();
    return [...issues];
  };
}

// Playwright の page.evaluate で描画済みの文字を測る。幅の比較だけでは行数制限・重なりを検出できない。
export function inspect() {
  const issues = new Set();
  const root = document.querySelector("dialog[open], [role=dialog][aria-modal=true]") ?? document.body;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const visible = new Map();
  const range = document.createRange();
  const graphemes = new Intl.Segmenter("ja", { granularity: "grapheme" });
  const japanese = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ー]/u;
  const rects = [];
  const id = el => el.tagName.toLowerCase() + (el.classList.length ? "." + el.classList[0] : "");
  const important = "h1,h2,h3,h4,button,summary,legend,.drawer-focus-text,.tcard-title,.tcard-focus-text,.prv-row-title,.prv-detail-pr-title,.prv-request strong,.wf-node-title,.dev-row-title,.dev-row-line,.mini-title,.mini-text,.ob-line";
  function info(el) {
    if (visible.has(el)) return visible.get(el);
    const css = getComputedStyle(el);
    const r = el.getBoundingClientRect();
    const box = { css, r, clipsX: /hidden|clip/.test(css.overflowX), clipsY: /hidden|clip/.test(css.overflowY) };
    visible.set(el,box);
    return box;
  }
  // 横書きが幅不足で1文字ずつ縦に積まれても、枠には収まる。行数や全体の
  // 平均文字数では、文の途中だけ狭まる場合や複数語の自然な折り返しを区別できない。
  function stackedJapanese(text, css) {
    const explicitBreaks = /^(pre|pre-line|pre-wrap|break-spaces)$/.test(css.whiteSpace);
    let top = null, single = false, run = 0;
    function endLine() {
      run = single ? run + 1 : 0;
      return run >= 4;
    }
    for (const { segment, index } of graphemes.segment(text.data)) {
      if (explicitBreaks && /[\r\n]/.test(segment)) {
        if (endLine()) return true;
        top = null;
        single = false;
        run = 0;
        continue;
      }
      if (!segment.trim()) continue;
      range.setStart(text, index);
      range.setEnd(text, index + segment.length);
      const box = range.getBoundingClientRect();
      if (!box.width || !box.height) continue;
      if (top === null || Math.abs(box.top - top) > 1) {
        if (endLine()) return true;
        top = box.top;
        single = japanese.test(segment);
      } else {
        single = false;
      }
    }
    return endLine();
  }
  const colors = new Map();
  const brush = document.createElement("canvas").getContext("2d", {willReadFrequently:true});
  function rgb(color) {
    if (!colors.has(color)) {
      brush.clearRect(0,0,1,1);
      brush.fillStyle = color;
      brush.fillRect(0,0,1,1);
      colors.set(color, [...brush.getImageData(0,0,1,1).data].map(n => n/255));
    }
    return colors.get(color);
  }
  function contrast(el, ancestors) {
    const mix = (base, layer, alpha) => base.map((c,i) => c + alpha * (layer[i] - c));
    let fg, bg = [1,1,1];
    const layers = [];
    for (const p of [...ancestors].reverse()) {
      const {css} = info(p);
      const color = rgb(css.backgroundColor);
      if (css.opacity !== "1") layers.push([bg,Number(css.opacity)]);
      bg = mix(bg, color, color[3]);
    }
    const css = info(el).css;
    const color = rgb(el instanceof SVGTextElement && css.fill !== "none" ? css.fill : css.color);
    fg = mix(bg, color, color[3]);
    for (const [under, opacity] of layers.reverse()) {
      bg = mix(under, bg, opacity);
      fg = mix(under, fg, opacity);
    }
    const luminance = color => color.reduce((y,c,i) => y + [0.2126,0.7152,0.0722][i] *
      (c <= 0.04045 ? c/12.92 : ((c+0.055)/1.055)**2.4),0);
    const a=luminance(bg), b=luminance(fg);
    return (Math.max(a,b)+0.05)/(Math.min(a,b)+0.05);
  }
  for (let text; (text = walker.nextNode());) {
    const el = text.parentElement;
    const value = text.data.trim();
    if (!value || !el || el.closest("script,style,option,template") || !el.checkVisibility({opacityProperty:true,visibilityProperty:true})) continue;
    const {css} = info(el);
    const label = id(el) + "「" + value.slice(0,24) + "」";
    const report = reason => issues.add(reason + " " + label);
    const ancestors = [];
    let hidden = false;
    for (let p = el; p; p=p.parentElement) {
      const {css:c, r} = info(p);
      if (r.width <= 1 && r.height <= 1 && (c.clipPath !== "none" || c.position === "absolute")) hidden = true;
      ancestors.push(p);
    }
    if (hidden) continue;
    range.selectNodeContents(text);
    const lines = Array.from(range.getClientRects()).filter(r => r.width > 0 && r.height > 0);
    if (!lines.length) continue;
    if (/[\uFFFD\u25A1]/u.test(value)) report("代替文字");
    if (lines.length >= 4 && value.length >= 4 && css.writingMode === "horizontal-tb" &&
        japanese.test(value) && stackedJapanese(text, css)) report("日本語が1文字ずつ4行以上");
    const primary = el.closest(important);
    const scale = ancestors.reduce((z, p) => {
      const transform = info(p).css.transform;
      if (transform === "none") return z;
      const matrix = new DOMMatrixReadOnly(transform);
      return z * Math.hypot(matrix.a, matrix.b);
    },1);
    const size = parseFloat(css.fontSize) * scale;
    if (size < (primary ? 11.9 : 10.9) && /[ぁ-ヿ一-龯]/u.test(value)) report("極小文字");
    if (!el.closest(":disabled") && contrast(el,ancestors) < (size >= 24 ? 3 : 4.5)) report("低コントラスト");
    if (primary && lines.length > 1 && /[ぁ-ヿ一-龯]/u.test(value) && !value.includes("\n")) {
      const tail = Array.from(value).slice(-2);
      if (tail.length === 2) {
        range.setStart(text, text.data.trimEnd().length - tail.join("").length);
        range.setEnd(text,text.data.trimEnd().length);
        const ends = range.getClientRects();
        if (ends.length > 1 && ends[ends.length-1].top - ends[0].top > 3) report("末尾一文字");
      }
    }
    for (const line of lines) {
      // スクロール領域からはみ出す行は見えている面積だけが重なり得る。
      let left = Math.max(0, line.left), top = Math.max(0, line.top);
      let right = Math.min(innerWidth, line.right), bottom = Math.min(innerHeight, line.bottom);
      let scrollX = false, scrollY = false;
      for (const p of ancestors) {
        const {css:c,r,clipsX,clipsY} = info(p);
        if (c.display === "contents" || c.display === "inline") continue;
        const outsideX = line.left < r.left-1 || line.right > r.right+1;
        const outsideY = line.top < r.top-3 || line.bottom > r.bottom+3;
        if (outsideX && clipsX && !scrollX) report("横欠け@" + id(p));
        if (outsideY && clipsY && !scrollY) report("縦欠け@" + id(p));
        // 列自身のスクロールと看板全体の両方で、実際に描かれる境界を検査する。
        const development = p.matches("[data-view=dev] .board");
        if ((development || p.matches("[data-view=board] .board, :is(.has-composer,[data-view=board]) .board-content .bcol-body")) && r.height > 0) {
          const view = development ? "開発一覧" : "仕事一覧";
          const inset = c.clipPath.match(/^inset\(([^)]+)\)$/)?.[1].split(" ").map(parseFloat);
          const y1 = r.top + (inset?.[0] ?? 0);
          const y2 = r.bottom - (inset?.[2] ?? inset?.[0] ?? 0);
          if (bottom > top && line.top < y1 - 1 && line.bottom > y1 + 1) report(view + "の先頭行が欠けている");
          if (bottom > top && line.top < y2 - 1 && line.bottom > y2 + 1) report(view + "の末尾行が欠けている");
          if (inset) {
            if (y1 - r.top > 40 || r.bottom - y2 > 40 || y1 >= y2) report(view + "の表示範囲が狭すぎる");
            top = Math.max(top,y1);
            bottom = Math.min(bottom,y2);
          }
        }
        if (c.overflowX === "auto" || c.overflowX === "scroll") scrollX = true;
        if (c.overflowY === "auto" || c.overflowY === "scroll") scrollY = true;
        if (c.overflowX !== "visible") {
          left = Math.max(left, r.left);
          right = Math.min(right, r.right);
        }
        if (c.overflowY !== "visible") {
          top = Math.max(top, r.top);
          bottom = Math.min(bottom, r.bottom);
        }
        if (c.position === "fixed") break;
      }
      if (!scrollX && (line.left < -1 || line.right > innerWidth+1)) report("画面外");
      if (!scrollY && (line.top < -3 || line.bottom > innerHeight+3)) report("画面外");
      if (right > left && bottom > top) rects.push({el, r:{left, right, top, bottom, height:line.height},label});
    }

  }
  // 画像やアイコンはテキストのない要素。文字と重なっても文字同士の比較では拾えない。
  for (const graph of root.querySelectorAll("img,svg.lucide")) {
    if (!graph.checkVisibility({opacityProperty:true,visibilityProperty:true})) continue;
    const r = graph.getBoundingClientRect();
    if (graph instanceof HTMLImageElement && !graph.naturalWidth) issues.add("画像未読込 " + id(graph));
    for (const {el,r:t,label} of rects) {
      if (graph.contains(el)) continue;
      const w = Math.min(t.right,r.right)-Math.max(t.left,r.left);
      const h = Math.min(t.bottom,r.bottom)-Math.max(t.top,r.top);
      if (w <= 3 || h <= 4) continue;
      const x = Math.max(t.left,r.left)+w/2, y = Math.max(t.top,r.top)+h/2;
      const cover = document.elementFromPoint(x,y)?.closest('[role=menu],.drawer-actions');
      if (cover && rgb(info(cover).css.backgroundColor)[3] === 1 && cover.contains(el) !== cover.contains(graph)) continue;
      let clipped = false;
      for (let ancestor = graph.parentElement; ancestor; ancestor = ancestor.parentElement) {
        const {css, r: box} = info(ancestor);
        if (css.overflowY !== "visible" && (y < box.top || y > box.bottom)) clipped = true;
        if (css.overflowX !== "visible" && (x < box.left || x > box.right)) clipped = true;
      }
      if (!clipped) issues.add("画像重なり " + id(graph) + " / " + label);
    }
  }
  rects.sort((a,b) => a.r.top - b.r.top);
  for (let i=0;i<rects.length;i++) {
    const a=rects[i];
    for (let j=i+1; j<rects.length && rects[j].r.top < a.r.bottom; j++) {
      const b=rects[j];
      const width = Math.min(a.r.right,b.r.right) - Math.max(a.r.left,b.r.left);
      const height = Math.min(a.r.bottom,b.r.bottom) - b.r.top;
      if (width <= 2 || height <= 0.35 * Math.min(a.r.height,b.r.height)) continue;
      // 不透明なメニューで背景を覆う場合、メニューの内側と外側の組だけは同時に見えない。
      const cover = document.elementFromPoint(Math.max(a.r.left,b.r.left)+width/2, b.r.top+height/2)
        ?.closest('[role=menu],.drawer-actions');
      if (cover && rgb(info(cover).css.backgroundColor)[3] === 1 && cover.contains(a.el) !== cover.contains(b.el)) continue;
      issues.add("重なり " + a.label + " / " + b.label);
    }
  }
  // フォームコントロールの表示値はテキストノードを持たない。
  const measure = document.createElement("canvas").getContext("2d");
  for (const el of root.querySelectorAll("select,input:not([type=checkbox]):not([type=radio]),textarea")) {
    if (!el.checkVisibility({opacityProperty:true,visibilityProperty:true})) continue;
    const {css} = info(el);
    const label = el instanceof HTMLSelectElement ? el.selectedOptions[0]?.text : el.value || el.placeholder;
    if (!label) continue;
    if (label.includes("\uFFFD")) issues.add("代替文字 " + id(el));
    const w = el.clientWidth - parseFloat(css.paddingLeft) - parseFloat(css.paddingRight);
    const h = el.clientHeight - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom);
    measure.font = css.font;
    if (h < parseFloat(css.fontSize) - 1) issues.add("入力欄縦欠け " + id(el));
    if (!(el instanceof HTMLTextAreaElement) && (el instanceof HTMLSelectElement || !el.value || el.readOnly)
        && measure.measureText(label).width > w - (el instanceof HTMLSelectElement ? 16 : 0) + 1) {
      issues.add("入力欄横欠け " + id(el) + "「" + label.slice(0,24) + "」");
    }
  }
  if (rects.length === 0) issues.add("文字なし");
  return [...issues];
}

export async function verifyInspector(context) {
  const page = await context.newPage();
  await page.setContent(`<div style="transform:scale(0.4);font-size:16px">縮小された文字</div>
  <select style="width:32px"><option>表示が切れている選択肢</option></select>
  <input style="height:4px" placeholder="低い入力欄">
  <div style="background:#111;color:#222">暗い文字</div>
  <div class="has-ticket" data-view="board"><div class="board" style="overflow:auto;height:38px">
    <div style="transform:translateY(-9px)">先頭行が欠けた仕事</div></div></div>
  <div data-view="dev"><div class="board" style="overflow:auto;height:12px">
    <div style="font:16px/22px sans-serif">開発の未達理由</div></div></div>
  <div data-view="board"><div class="board" style="overflow:auto;height:12px">
    <div style="font:16px/22px sans-serif">末尾行が欠けた仕事</div></div></div>
  <div>\uFFFD</div>
  <div style="width:24px;overflow:hidden;white-space:nowrap">読めない文字</div>
  <div style="height:16px;overflow:hidden">検査<br>二行目</div>
  <button style="font:16px monospace;word-break:break-all;width:5ch;padding:0;border:0">注文あ</button>
  <div style="position:absolute;top:310px;left:8px">ロゴに隠れた案内</div>
  <img style="position:absolute;top:310px;left:8px" width="64" height="32"
    src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg'%3E%3Crect width='64' height='32'/%3E%3C/svg%3E">
  <div style="position:absolute;top:250px">重なる文字列</div><div style="position:absolute;top:250px">読めない文字</div>`);
  const found = await page.evaluate(inspect);
  for (const issue of ["開発一覧の末尾行が欠けている","仕事一覧の先頭行が欠けている","仕事一覧の末尾行が欠けている","横欠け","縦欠け","重なり","末尾一文字","極小文字","低コントラスト","画像重なり","代替文字","入力欄横欠け","入力欄縦欠け"]) {
    assert.ok(found.some(entry => entry.startsWith(issue)), "検査器が不具合を見逃しました " + issue + " " + found.join());
  }
  // 外側の画面に収まっていても、個別の列で文字が切れたら失敗する。
  await page.setContent(`<div class="has-composer"><div class="board-content">
    <div class="bcol-body" style="overflow:auto;height:41px;clip-path:inset(11px 0 9px);font:16px/22px sans-serif">
      <div>列の上端</div><div>列の下端</div>
    </div></div></div>`);
  const lane = await page.evaluate(inspect);
  for (const [edge,word] of [["先頭","上端"],["末尾","下端"]]) {
    assert.ok(lane.some(entry => entry.startsWith("仕事一覧の" + edge + "行が欠けている") && entry.includes(word)),
      "列の中で欠けた文字を見逃した " + word);
  }
  await page.setContent(`<style>
    body { display:flex; align-items:start; gap:32px; font:16px/22px sans-serif; }
    div { width:1em; word-break:break-all; }
    .partial { padding-left:5em; text-indent:-5em; }
    .words { width:2.2em; }
    .manual, .mixed { white-space:pre-wrap; }
    .vertical { writing-mode:vertical-rl; height:8em; width:auto; }
  </style>
  <div class="stack">未保存の変更があります</div>
  <div class="partial">予約注文の変更を確認する</div>
  <div class="mixed">確認\n注文の変更</div>
  <div class="spaces">注 文 集 計</div>
  <div class="words">注文 集計 確認 完了</div>
  <div class="manual">注\n文\n集計\n確\n認</div>
  <div>注<br>文<br>集<br>計</div>
  <div class="vertical">注文を集計する</div>
  <div>未保存</div>`);
  assert.deepEqual(await page.evaluate(inspect), [
    "日本語が1文字ずつ4行以上 div.stack「未保存の変更があります」",
    "日本語が1文字ずつ4行以上 div.partial「予約注文の変更を確認する」",
    "日本語が1文字ずつ4行以上 div.mixed「確認\n注文の変更」",
    "日本語が1文字ずつ4行以上 div.spaces「注 文 集 計」",
  ]);
  await page.evaluate(watchOpening, ".choice");
  await page.evaluate(() => {
    document.body.innerHTML = `<style>@keyframes reveal {from {opacity:0} to {opacity:1}}</style>
      <div style="opacity:.3"><div><button id="dim" class="choice">設定</button></div></div>
      <div style="opacity:.994"><div style="opacity:.994"><button id="nested" class="choice">実行役</button></div></div>
      <div style="animation:reveal .2s .1s"><button id="late" class="choice">段階</button></div>
      <div><button id="clear" class="choice">方針</button></div>`;
  });
  const opening = await page.evaluate(() => {
    for (const animation of document.getAnimations()) animation.finish();
    for (const el of document.querySelectorAll("div")) el.style.opacity = "1";
    return window.openingIssues();
  });
  assert.deepEqual(opening, ["初期表示で不透明度不足 dim", "初期表示で不透明度不足 nested", "初期表示を待たせる演出 late"]);
  if (await page.evaluate(() => !!document.startViewTransition)) {
    await page.addStyleTag({content:"::view-transition-new(root) {animation:reveal 1s 1s both}"});
    const covered = await page.evaluate(async () => {
      const transition = document.startViewTransition(() => {});
      await transition.ready;
      const errors = window.openingIssues();
      transition.skipTransition();
      return errors;
    });
    assert.ok(covered.some(issue => issue.endsWith("::view-transition-new(root)")), "前画面との重なりを見逃しました");
  }
  await page.close();
}
