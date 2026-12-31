// 初期の書店データで、見るだけの移動と順序の変更を区別する。
export async function verifyBoardMove({ page, open }) {
  await open();
  const card = id => page.locator('.has-composer .board-content [data-ticket="' + id + '"]');
  const todo = page.locator(".bcol-todo [data-ticket]");
  const order = () => todo.evaluateAll(rows => rows.map(row => Number(row.dataset.ticket)));
  await card(16).waitFor();
  const before = await order();
  if (before[0] !== 16 || before[1] !== 17) throw new Error("新着の先頭2件が並べ替え前の順序と異なる");

  // 要対応・新着・実行中・ブロックは DOM 順が表示順と異なる。
  const across = async (key, lane) => {
    const expected = await page.locator(lane + " [data-ticket]").evaluateAll(cards => {
      const center = el => {
        const box = el.getBoundingClientRect();
        return box.top + box.height / 2;
      };
      const y = center(document.activeElement);
      const delta = el => Math.abs(center(el) - y);
      return cards.sort((a,b) => delta(a) - delta(b))[0]?.dataset.ticket;
    });
    await page.keyboard.press(key);
    if (!expected || !await card(expected).evaluate(el => el === document.activeElement)) {
      throw new Error(key + " で隣の列の近い高さにある仕事へ移れない " + lane);
    }
  };
  await card(16).focus();
  await across("ArrowRight", ".bcol-stack");
  await across("ArrowRight", ".bcol-blocked");
  await across("ArrowLeft", ".bcol-stack");
  await card(17).focus();
  await across("ArrowLeft", ".attention-list");

  const drag = async target => {
    const center = el => {
      const box = el.getBoundingClientRect();
      const x = box.left + box.width / 2;
      const y = box.top + box.height / 2;
      if (!el.contains(document.elementFromPoint(x,y))) throw new Error("カードを直接つかめない #" + el.dataset.ticket);
      return {x,y};
    };
    const start = await card(16).evaluate(center);
    const end = await target.evaluate(center);
    await page.mouse.move(start.x, start.y);
    await page.mouse.down();
    try {
      await page.mouse.move(start.x, start.y + 9, {steps:3});
      await page.locator('.tslot.is-dragging [data-ticket="16"]').waitFor();
      await page.mouse.move(end.x, end.y, {steps:8});
    } finally {
      await page.mouse.up();
    }
    await page.locator(".tslot.is-dragging").waitFor({state:"detached"});
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    if (await page.locator(".drawer").count()) throw new Error("並べ替えがクリックとして処理された");
  };
  await card(16).focus();
  await drag(page.locator(".bcol-stack .tslot [data-ticket]").first());
  if ((await order()).join() !== before.join() || await page.evaluate(() => window.boardMoves.length)) {
    throw new Error("隣の列に落とすか左右に移動しただけで仕事の順番が変わった");
  }
  await drag(card(17));
  const after = [17,16,...before.slice(2)];
  const moves = await page.evaluate(() => window.boardMoves);
  if ((await order()).join() !== after.join() || moves.length !== 1 || moves[0][0] !== 16 ||
      moves[0][1] !== (after[2] ?? null)) throw new Error("同じ列の2件をドラッグで一度だけ入れ替えられない");
  await page.waitForFunction(() => {
    const [first, second] = document.querySelectorAll(".bcol-todo [data-ticket]");
    return first.getBoundingClientRect().bottom < second.getBoundingClientRect().top;
  });
  // 他の列の詳細を見て戻っても、読みかけの完了列を先頭に巻き戻さない。
  await page.locator(".bcol-expand").click();
  const finished = page.locator(".bcol-done .bcol-body");
  const offset = await finished.evaluate(el => {
    el.scrollTop = el.scrollHeight;
    return el.scrollTop;
  });
  await card(9).click();
  await page.locator('.drawer[aria-label^="#9 "]').waitFor();
  await page.keyboard.press("Escape");
  await page.locator('.has-composer [data-ticket="9"]:focus').waitFor();
  if (await finished.evaluate(el => el.scrollTop) !== offset) throw new Error("質問を閉じたら別の列の位置が変わった");
}
