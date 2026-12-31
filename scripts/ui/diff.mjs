import { checkComposition } from "./ime.mjs";

// 行番号とコメントが別の画面に分かれたり、横スクロールの外に隠れたりしていないか。
async function checkAnchor(line, note) {
  const code = await line.locator(".diff-code").evaluate(el => {
    const range = document.createRange();
    range.selectNodeContents(el);
    const r = range.getBoundingClientRect();
    const clip = el.closest(".diff-hunk").getBoundingClientRect();
    const panel = el.closest(".diff-main").getBoundingClientRect();
    return { visible:[clip,panel].every(box => r.left >= box.left && r.right <= box.right && r.top >= box.top && r.bottom <= box.bottom),
      bottom:r.bottom, height:parseFloat(getComputedStyle(el).lineHeight) };
  });
  const box = await note.boundingBox();
  if (!code.visible || !box || box.y < code.bottom || box.y - code.bottom >= code.height)
    throw new Error("コメントと対象行を続けて読めない");
}

async function checkLongComment(field, check, line) {
  const value = [
    "返金できる条件を整理してください。",
    "支払い前の注文は期限に関係なく対象外です。",
    "支払い済みの注文は、次の例で確認してください。",
    "・30日目に発送済み",
    "・31日目に発送済み",
    "・31日目に発送前",
    "・発送直後に取り消しが届いた場合",
    "期限の起算日も教えてください。",
    "支払い前の例も残してください。",
  ].join("\n");
  await field.fill(value);
  for (const end of [true, false]) {
    await field.press(end ? "Control+End" : "Control+Home");
    await check(end ? "diff-long-end" : "diff-long-start", ".diff-editor textarea");
    const reading = await field.evaluate(el => ({
      top:el.scrollTop, bottom:el.scrollHeight - el.clientHeight - el.scrollTop,
      height:el.clientHeight, row:parseFloat(getComputedStyle(el).lineHeight),
      selection:el.selectionStart, text:el.value,
    }));
    const { top, bottom, height, row, selection, text } = reading;
    // Chromium はキャレットの下に最大2pxの余裕を残す。表示域自体は整数行にする。
    if (text !== value || selection !== (end ? value.length : 0) || height % row !== 0 ||
      (end ? top : bottom) < row || Math.abs(end ? bottom : top) > 2)
      throw new Error("長いコメントの端で文字の行が欠ける " + JSON.stringify(reading));
    await checkAnchor(line, field.locator(".."));
  }
}

export async function checkDiff({page, open, check, click, button, ticket}) {
  const draft = page.locator(".drawer textarea[data-jump=reply]");
  const file = path => page.locator(".diff-file-btn").filter({hasText:path});
  const source = "src/orders/refund.ts";
  const test = "tests/orders/refund.test.ts";
  const line = page.locator(".diff-line-add").filter({hasText:"return paid && (withinWindow || notShipped);"});
  const spec = page.locator(".diff-line-add").filter({hasText:"発送前なら期間外でも返金できる"});
  const field = page.locator(".diff-comment textarea");
  const note = page.locator(".diff-draft");
  const send = page.locator(".diff-send");
  const submitted = page.locator(".diff-submitted");
  const actions = () => page.evaluate(() => window.reviewCalls);
  const ordinary = "出荷後の問い合わせ対応は別途まとめてください。";
  const first = "未発送の条件を再確認してください。";
  const second = "支払い前に返金できない例も追加してください。";

  await open("diff");
  await ticket(12);
  await draft.fill(ordinary);
  await click(".drawer-diff-summary");
  await page.mouse.move(0,0);
  await check("diff-live", ".diff-ask");
  const broken = await page.locator(".diff-path > *").evaluateAll(parts => parts.filter(el => {
    const r = document.createRange();
    r.selectNodeContents(el);
    return r.getClientRects().length !== 1;
  }).map(el => el.innerText));
  if (broken.length) throw new Error("短いファイル名かフォルダー名の途中で改行 " + broken);
  if (await send.count() || await field.count() || await page.locator(".diff-ask").count() !== 4)
    throw new Error("書き始める前の差分で対象行や送信操作が不正");

  const columns = await page.locator(".diff-ask").evaluateAll(items => items.map(el => el.getBoundingClientRect().left));
  if (new Set(columns).size !== 1) throw new Error("追加行と削除行でコメントの操作位置がずれている");

  // Tab 停止はファイル中に1つだけ。変更前19行目から変更後21行目へ移動。
  if (await page.locator(".diff-ask[tabindex='0']").count() !== 1) throw new Error("変更行ごとにタブ移動が必要");
  await page.locator(".diff-line-del .diff-ask").focus();
  for (let i = 0; i < 3; i++) await page.keyboard.press("ArrowDown");
  await page.keyboard.press("c");
  await page.locator(".diff-comment textarea:focus").waitFor();
  await checkLongComment(field, check, line);
  await field.fill("");
  await checkComposition(page, field, check, {
    scene:"diff-edit", selector:".diff-comment textarea", submitted:".diff-submitted, .diff-problem",
    draft:"未発送の条件を再確認",
  });
  await checkAnchor(line, page.locator(".diff-comment:has(textarea)"));
  if (await field.inputValue() !== first || (await actions()).attempts.length) throw new Error("変換中にコメントを誤送信");
  await field.press("Escape");
  await line.locator(".diff-ask:focus").waitFor();
  if (await field.count() || await note.innerText() !== first)
    throw new Error("Esc で変更行に戻れないか、下書きが失われた");

  await file(test).click();
  await spec.locator(".diff-ask").click();
  await field.fill("追加するテストを検討");
  await click(".diff-comment-remove");
  if (await file(test).locator(".diff-count").count() || await file(source).locator(".diff-count").count() !== 1 ||
      await send.innerText() !== "実行役に1件を送る") throw new Error("別ファイルの指摘まで削除したか件数が不正");
  await spec.locator(".diff-ask").click();
  await field.fill("支払い前の例を追加");
  await file(source).click();
  if (await note.innerText() !== first) throw new Error("別のファイルの本文が混入");
  await file(test).click();
  await note.click();
  if (await field.inputValue() !== "支払い前の例を追加") throw new Error("ファイル移動で入力が消失");
  await field.fill(second);
  await field.press("Escape");
  await check("diff-batch", ".diff-send");
  await checkAnchor(spec, note);
  if (await note.innerText() !== second || await send.innerText() !== "実行役に2件を送る" ||
      await page.locator(".diff-file-btn .diff-count").count() !== 2 || (await actions()).attempts.length)
    throw new Error("コメントの件数か未送信状態が不正");

  await page.keyboard.press("Escape");
  if (await draft.inputValue() !== ordinary) throw new Error("差分から戻った時に通常の追加指示が変更された");
  await ticket(9);
  await ticket(12);
  await click(".drawer-diff-summary");
  await file(source).click();
  if (await note.innerText() !== first || await send.innerText() !== "実行役に2件を送る" || (await actions()).attempts.length)
    throw new Error("仕事の切り替えで対象別のコメントが失われた");

  await send.click();
  await check("diff-problem", ".diff-problem");
  const failed = await actions();
  if (failed.attempts.length !== 1 || failed.calls.length || !(await page.locator(".diff-problem").innerText()).includes("実行役に接続できません") ||
      await note.innerText() !== first || await send.innerText() !== "実行役に2件を送る")
    throw new Error("送信失敗後に理由と再送内容を確認できない");
  await file(test).click();
  if (await note.innerText() !== second) throw new Error("送信失敗で別ファイルの下書きが消失");
  const bounds = await send.boundingBox();
  await page.mouse.dblclick(bounds.x + bounds.width/2, bounds.y + bounds.height/2, {delay:60});
  await page.waitForFunction(() => window.reviewCalls.attempts.length >= 2);
  const waiting = await actions();
  if (waiting.attempts.length !== 2 || waiting.calls.length || await page.locator(".diff-send:enabled").count())
    throw new Error("再送が始まらないか送信中に二重送信できる");
  await page.evaluate(() => window.dispatchEvent(new Event("deliver-review")));
  await check("diff-submitted", ".diff-submitted");
  await checkAnchor(spec, submitted);
  const { attempts, calls } = await actions();
  const expected = source + " の追加行（変更後 21行目）\n" + first + "\n\n" + test + " の追加行（変更後 2行目）\n" + second;
  if (calls.length !== 1 || calls[0].args[0] !== 12 || calls[0].args[1] !== expected || calls[0].args[2] !== "running" ||
      attempts.some(([id, text, target, , , review]) => id !== 12 || text !== expected || !target.activeRun || !review?.version ||
        review.lines.length !== 2 || review.lines.some((item, i) => item.path !== [source,test][i] ||
          item.kind !== "add" || item.line !== [21,2][i] || item.oldPath !== null)))
    throw new Error("実行役に届く指示の宛先、位置、本文か送信数が不正");

  for (const [path, text] of [[test,second], [source,first]]) {
    await file(path).click();
    if (await send.count() || await note.count() || !(await submitted.innerText()).includes("送信待ち") ||
        !(await submitted.innerText()).includes(text)) throw new Error("送信待ちのコメントが未送信または受領済みに見える");
    if (await submitted.getByRole("button").count()) throw new Error("送信待ちのまま確認済みにできる");
  }
  await page.evaluate(() => window.dispatchEvent(new Event("accept-review")));
  await check("diff-accepted", ".diff-submitted button");
  for (const path of [source,test]) {
    await file(path).click();
    if (!(await submitted.innerText()).includes("送信済み")) throw new Error("送信後に送信待ちと表示された");
    await submitted.getByRole("button", {name:"確認済みにする"}).click();
    if (await submitted.count()) throw new Error("確認したコメントが残っている");
  }
  await button("差分を閉じる");
  if (await draft.inputValue() !== ordinary || (await actions()).attempts.length !== 2)
    throw new Error("確認操作で重複送信したか通常の書きかけが失われた");

  await open("diff-refresh");
  await ticket(12);
  await click(".drawer-diff-summary");
  const viewport = page.locator(".diff-main");
  const scrollTop = () => viewport.evaluate(el => el.scrollTop);
  const reading = await viewport.evaluate(el => el.scrollTop = 680);
  await file(test).click();
  if (await scrollTop()) throw new Error("別ファイルに読み位置を転用");
  await file(source).click();
  if (Math.abs(await scrollTop() - reading) > 1) throw new Error("ファイルの往復で読み位置を失った");
  await button("差分を閉じる");
  await click(".drawer-diff-summary");
  if (Math.abs(await scrollTop() - reading) > 1) throw new Error("再表示で読み位置を失った");
  await viewport.evaluate(el => el.scrollTop = 0);
  await line.locator(".diff-ask").click();
  await field.fill(first);
  await page.evaluate(() => window.dispatchEvent(new Event("change-review-line")));
  await button("差分を読み直す");
  await check("diff-changed", ".diff-unplaced");
  if (await field.count() || await send.isEnabled() || !(await page.locator(".diff-unplaced").innerText()).includes(first))
    throw new Error("変更された行に下書きを転用したか、本文が失われた");
  await button("行を選び直す");
  await page.locator(".diff-line-add").filter({hasText:"return paid && notShipped;"}).locator(".diff-ask").click();
  await check("diff-rebound", ".diff-comment textarea");
  if (await field.inputValue() !== first || !await send.isEnabled() || await page.locator(".diff-unplaced").count())
    throw new Error("選び直した変更行に下書きが復元されない");
}
