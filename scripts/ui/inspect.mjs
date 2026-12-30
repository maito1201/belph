import assert from "node:assert/strict";

// Playwright の page.evaluate で描画済みの文字を測る。幅の比較だけでは行数制限・重なりを検出できない。
export function inspect() {
  const issues = new Set();
  const root = document.querySelector("dialog[open], [role=dialog][aria-modal=true]") ?? document.body;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const visible = new Map();
  const range = document.createRange();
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
  <div>\uFFFD</div>
  <div style="width:24px;overflow:hidden;white-space:nowrap">読めない文字</div>
  <div style="height:16px;overflow:hidden">検査<br>二行目</div>
  <button style="font:16px monospace;word-break:break-all;width:5ch;padding:0;border:0">注文あ</button>
  <div style="position:absolute;top:310px;left:8px">ロゴに隠れた案内</div>
  <img style="position:absolute;top:310px;left:8px" width="64" height="32"
    src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg'%3E%3Crect width='64' height='32'/%3E%3C/svg%3E">
  <div style="position:absolute;top:250px">重なる文字列</div><div style="position:absolute;top:250px">読めない文字</div>`);
  const found = await page.evaluate(inspect);
  for (const issue of ["横欠け","縦欠け","重なり","末尾一文字","極小文字","低コントラスト","画像重なり","代替文字","入力欄横欠け","入力欄縦欠け"]) {
    assert.ok(found.some(entry => entry.startsWith(issue)), "検査器が不具合を見逃しました " + issue + " " + found.join());
  }
  await page.close();
}
