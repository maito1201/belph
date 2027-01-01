// 書店の初期状態。表示から逆算すると、仕事と件数を同時に消す誤りを検出できない。
export async function checkInitialBoard(page, scene) {
  const columns = [
    ["要対応", [12, 9, 35]],
    ["新着", [16, 17, 34, 37]],
    ["実行中", [13, 41, 33]],
    ["ブロック", [15, 32]],
  ];
  const long = scene === "long-board";
  const facts = [
    [12, "PR #482 のレビュー指摘に対応", long
      ? "pnpm --filter @bookshop/orders exec vitest run packages/checkout/src/booking/VerifyPreorderInventoryBeforeProcessingPayment.test.ts"
      : "git push origin fix/review-482"],
    [9, long ? "予約商品の注文と在庫引当を管理するライブラリを更新し、注文確定後の通知を確認する" : "依存ライブラリの更新",
      long ? "予約商品のライブラリに互換性のない変更があります。今回は小規模な更新に絞り、メジャー更新を次回に回してよいですか？"
        : "メジャー更新を含めるか決めてください"],
    [16, "#dev-help の質問に回答", "実行予約なし"],
    [13, "週次レポートの下書き", long ? "注文情報の差分を確認しています。集計が終わり次第、販売日ごとの在庫引当を照合します。" : "先週分の数字を集計中"],
    [15, "本番エラー通知の調査", "ログ基盤の閲覧権限がまだ付与されていない"],
  ];
  await page.locator(".has-composer .board-content").evaluate((root, { columns, facts }) => {
    const rect = node => node.getBoundingClientRect();
    const lanes = [...root.querySelectorAll(".bcol")].sort((a,b) => rect(a).left - rect(b).left);
    const card = id => root.querySelector('[data-ticket="' + id + '"]');
    const focus = id => card(id).querySelector(".tcard-focus-text");
    const read = node => node.innerText.trim();
    function problem() {
      if (lanes.length !== columns.length + 1) return "列が不足または重複";
      const done = lanes.at(-1).querySelector(".bcol-expand");
      if (!done || read(done.querySelector(".bcol-title")) !== "完了" || read(done.querySelector(".bcol-count")) !== "4件")
        return "右端に完了件数がない";
      const heads = lanes.map(lane => rect(lane.querySelector(".bcol-head, .bcol-expand")));
      for (const [i, head] of heads.entries()) {
        if (Math.abs(head.top - heads[0].top) > 3 || (i && head.left < heads[i-1].right - 1))
          return "列が横に並んでいない";
      }
      for (const [i, [name, ids]] of columns.entries()) {
        const lane = lanes[i];
        const rows = [...lane.querySelectorAll("[data-ticket]")];
        if (read(lane.querySelector(".bcol-title")) !== name ||
            read(lane.querySelector(".bcol-count")) !== String(ids.length) ||
            rows.map(r => r.dataset.ticket).join() !== ids.join()) return "所属・順序・件数 " + name;
        const head = heads[i], first = rect(rows[0]);
        if (first.top < head.bottom - 1 || first.top > head.bottom + head.height ||
            rows.some(el => rect(el).left < head.left - 1 || rect(el).right > head.right + 1))
          return "見出しとカードの位置 " + name;
      }
      for (const [id, title, reason] of facts) {
        if (read(card(id).querySelector(".tcard-title")) !== title || read(focus(id)) !== reason)
          return "仕事と要点の不一致 #" + id;
      }
      const question = getComputedStyle(focus(9));
      const aside = getComputedStyle(card(9).querySelector(".tcard-sub"));
      if (parseFloat(question.fontSize) <= parseFloat(aside.fontSize) ||
          Number(question.fontWeight) <= Number(aside.fontWeight)) return "問いより補足が強い";
    }
    const initial = problem();
    if (initial) throw new Error("初期ボード " + initial);
    // 実際に表示した画面を一時的に壊す。例外や無関係な失敗を検出成功に数えない。
    function reject(reason, change, restore) {
      let actual;
      try { change(); actual = problem(); }
      finally { restore(); }
      if (actual !== reason) throw new Error("看板の反例 " + reason + " を見逃した " + actual);
    }
    const shift = (node, reason) => {
      const before = node.style.translate;
      reject(reason, () => { node.style.translate = "0 150px"; }, () => { node.style.translate = before; });
    };
    const layout = root.style.display;
    reject("列が横に並んでいない", () => { root.style.display = "block"; }, () => { root.style.display = layout; });
    shift(lanes[1].querySelector(".bcol-body"), "見出しとカードの位置 新着");
    const question = focus(9), original = question.firstChild.data;
    reject("仕事と要点の不一致 #9", () => { question.firstChild.data = read(focus(13)); },
      () => { question.firstChild.data = original; });
    const size = question.style.fontSize;
    reject("問いより補足が強い", () => { question.style.fontSize = "11px"; }, () => { question.style.fontSize = size; });
    const row = card(37), parent = row.parentNode, next = row.nextSibling;
    const count = lanes[1].querySelector(".bcol-count").firstChild;
    reject("所属・順序・件数 新着", () => { row.remove(); count.data = "3"; },
      () => { parent.insertBefore(row, next); count.data = "4"; });
    if (problem()) throw new Error("反例の検査後にボードが変わった");
  }, { columns, facts });
  await checkColumns(page, columns.map(([title]) => title));
}

// DOM の順序はキーボード用。看板は実際に見える左からの順と、列ごとの読める範囲で検査する。
export async function checkColumns(page, expected) {
  await page.locator(".has-composer .board-content").evaluate(async (content, titles) => {
    const rect = node => node.getBoundingClientRect();
    const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const fail = message => { throw new Error("看板 " + message); };
    const board = content.closest(".board");
    const bounds = rect(board);
    if (document.querySelector(".board-return")) fail("看板に要対応へ戻るボタンがある");
    if (getComputedStyle(content.querySelector(".bcols")).display !== "contents")
      fail("要対応と進捗の列が別の領域になっている");
    // 再開予定と実行中は一つの列に上下に並ぶ。列の先頭の見出しだけを横に比較する。
    const sections = [...content.querySelectorAll(".bcol")].filter(col => col.querySelector("[data-ticket]"));
    const lanes = [...new Set(sections.map(col => col.closest(".bcol-stack") || col))];
    const heads = lanes.map(col => col.querySelector(".bcol-head")).sort((a,b) => rect(a).left - rect(b).left);
    const actual = heads.map(h => h.querySelector(".bcol-title").innerText);
    if (actual.join() !== titles.join()) fail("列の順または件数が違う " + actual.join());
    const positions = heads.map(rect);
    positions.forEach((head, i) => {
      if (!head.width || !head.height || Math.abs(head.top - positions[0].top) > 3 ||
          Math.abs(head.height - positions[0].height) > 3 ||
          (i && head.left < positions[i-1].right - 1) || head.left < bounds.left - 1 || head.right > bounds.right + 1)
        fail(titles[i] + " の見出しが横一線に収まらない");
    });
    const rows = [...content.querySelectorAll(".tcard[data-ticket]")];
    if (!rows.length || new Set(rows.map(row => row.dataset.ticket)).size !== rows.length)
      fail("チケットの欠落または重複");
    for (const row of rows) {
      const id = "#" + row.dataset.ticket;
      const box = rect(row);
      const body = rect(row.closest(".bcol-body"));
      if (box.left < body.left - 1 || box.right > body.right + 1) fail(id + " が列の横幅を超えている");
      const parts = [".tcard-id", ".tcard-title", ".tcard-focus-text"].map(selector => {
        const item = row.querySelector(selector);
        if (!item?.innerText.trim() || (selector === ".tcard-id" && item.innerText.trim() !== id))
          fail(id + " の番号・件名・要点の欠落 " + selector);
        const r = rect(item);
        if (!r.width || !r.height || r.left < box.left - 1 || r.right > box.right + 1 ||
            r.top < box.top - 1 || r.bottom > box.bottom + 1) fail(id + " の枠からはみ出す " + selector);
        return r;
      });
      if (parts.some((a,i) => parts.slice(i+1).some(b =>
        Math.min(a.right,b.right) - Math.max(a.left,b.left) > 1 &&
        Math.min(a.bottom,b.bottom) - Math.max(a.top,b.top) > 1))) fail(id + " の番号・件名・要点が重なる");
    }
    const bodies = sections.map(col => col.querySelector(".bcol-body"));
    for (const body of bodies) {
      const label = body.parentElement.getAttribute("aria-label");
      const count = Number(body.parentElement.querySelector(".bcol-count").innerText);
      if (body.querySelectorAll("[data-ticket]").length !== count) fail(label + " の件数と中身が一致しない");
      if (body.scrollHeight <= body.clientHeight + 1) continue;
      if (!["auto","scroll"].includes(getComputedStyle(body).overflowY)) fail(label + " の末尾に進めない");
      const initial = bodies.map(b => b.scrollTop);
      body.scrollTop = body.scrollHeight;
      await frame();
      const last = rect([...body.querySelectorAll("[data-ticket]")].at(-1));
      if (last.bottom > rect(body).bottom + 1 || last.bottom > bounds.bottom + 1 ||
          heads.some((h,i) => Math.abs(rect(h).top - positions[i].top) > 1) ||
          bodies.some((b,i) => b !== body && b.scrollTop !== initial[i]) || document.querySelector(".board-return"))
        fail(label + " の末尾が隠れるか、見出し・他の列も動いた");
      body.scrollTop = initial[bodies.indexOf(body)];
      await frame();
    }
  }, expected);
}

// 静止画を撮る頃には消える、詳細から看板に戻った最初のフレームの発光を検査する。
export async function checkQuietReturn(page, id) {
  await page.evaluate(id => {
    window.boardRestored = new Promise(resolve => {
      const observer = new MutationObserver(() => {
        const board = document.querySelector(".has-composer .board-content");
        if (!board) return;
        observer.disconnect();
        const cards = [...board.querySelectorAll(".tcard[data-ticket]")].filter(card =>
          card.dataset.ticket !== String(id) && !card.matches(":hover, :focus-visible"));
        const flash = () => cards.find(card => card.getAnimations().some(animation =>
          animation instanceof CSSTransition &&
          /^(border-.*-color|background-color)$/.test(animation.transitionProperty)));
        if (!cards.length) return resolve("確認できる別のカードがない");
        const changed = flash();
        if (changed) return resolve("看板に戻ると別のカードが光った #" + changed.dataset.ticket);
        // 同じ描画中に一度だけ、関係のない仕事の白い枠を再現する。
        const card = cards[0];
        const previous = card.style.cssText;
        try {
          card.style.transition = "border-color 120ms";
          card.style.borderColor = "white";
          resolve(flash() === card ? null : "無関係なカードの白い枠を見逃した");
        } finally {
          card.style.transition = "none";
          card.style.borderColor = "";
          card.getAnimations();
          card.style.cssText = previous;
        }
      });
      observer.observe(document.body, {subtree:true, childList:true, attributes:true, attributeFilter:["class"]});
    });
  }, id);
  await page.keyboard.press("Escape");
  await page.locator('.has-composer [data-ticket="' + id + '"]:focus').waitFor();
  const problem = await page.evaluate(() => window.boardRestored);
  if (problem) throw new Error(problem);
}

// 仕事の少ない日も、詳細や会話を開いたままでも同じ状態列を保つ。
export async function checkBoardContext(page, overview = false, attention = true) {
  const problem = await page.locator(".board-content").evaluate((root, [full, waiting]) => {
    const q = s => root.querySelector(s);
    const lanes = [q(".attention-list, .bcols > .bcol-needs_you"),q(".bcols > .bcol-todo"),q(".bcols > :is(.bcol-running,.bcol-stack)"),
      q(".bcols > .bcol-blocked"),q(".bcols > .bcol-done")];
    const counts = waiting ? [1,0,0,0,8] : [0,0,1,0,8];
    function check() {
      if (full && !root.closest(".has-composer")) return "背景処理でボードが閉じた";
      if (!lanes.every(Boolean)) return "空の工程が消えた";
      const rects = lanes.map(lane => lane.getBoundingClientRect());
      for (const [i,lane] of lanes.entries()) {
        const r = rects[i];
        if (r.width < 120 || r.height < 150 || Math.abs(r.top - rects[0].top)>1 ||
            (i > (full ? 0 : 1) && r.left < rects[i-1].right-1)) return "カンバンの列が崩れた";
        // 併用時は要対応の右隣だけを横送りする。表示される二列の重なりは下で別途判定。
        const title = lane.querySelector(".bcol-title");
        if (title.innerText !== ["要対応","新着","実行中","ブロック","完了"][i] ||
            title.getBoundingClientRect().right > r.right+1) return "状態名を読み比べられない";
        if (Number(lane.querySelector(".bcol-count").innerText) !== counts[i]) return "工程の枚数が違う";
      }
      const b = root.closest(".board").getBoundingClientRect();
      if (full && rects[4].right > b.right+1) return "完了列が画面外に押し出された";
      if (rects[0].x < b.x-1 || rects[4].right > b.right+1 || rects[4].left < rects[0].right-1)
        return "要対応と完了の仕事を同時に見られない";
      for (const [i,id] of [[waiting ? 0 : 2,9],[4,101]]) {
        const card = lanes[i].querySelector('[data-ticket="' + id + '"]');
        if (!card) return "工程と実際のカードが違う";
        const box = card.getBoundingClientRect();
        if (box.width < 100 || box.height < 20 || box.top < rects[i].top ||
            box.left < rects[i].left-1 || box.right > rects[i].right+1 || box.bottom > b.bottom+1)
          return "仕事が列から見えなくなった";
      }
    }
    const initial = check();
    if (initial) return initial;
    if (full) {
      const panel = root.closest(".has-composer");
      panel.classList.remove("has-composer");
      try {
        if (check() !== "背景処理でボードが閉じた") return "併用への勝手な移行を見逃した";
      } finally {panel.classList.add("has-composer");}
    }
    const first = lanes[4].querySelector('[data-ticket="101"]');
    const oldCard = first.style.translate;
    try {
      first.style.translate = "0 100vh";
      if (check() !== "仕事が列から見えなくなった") return "見出しだけ残った列を見逃した";
    } finally {first.style.translate = oldCard;}
    const lane = lanes[1], old = lane.style.translate;
    try {
      lane.style.translate = "0 100px";
      if (check() !== "カンバンの列が崩れた") return "空の列の縦落ちを見逃した";
    } finally {lane.style.translate = old;}
    if (full) {
      const end = lanes[4];
      const oldEnd = end.style.translate;
      try {
        end.style.translate = "100vw 0";
        if (check() !== "完了列が画面外に押し出された") return "完了列の見切れを見逃した";
      } finally {end.style.translate = oldEnd;}
    }
    return check();
  }, [overview, attention]);
  if (problem) throw new Error(problem);
}
