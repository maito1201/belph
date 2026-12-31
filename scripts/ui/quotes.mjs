// 末尾の一文を選び、原文の先頭と入れ替わらずに正しい相手へ届くかを調べる。
export async function checkQuotes({page, open, check, click, button, ticket}) {
  const select = async (selector, text) => {
    const startY = await page.locator(selector).evaluate((el, text) => {
      const node = el.firstChild;
      const start = node.textContent.indexOf(text);
      if (start < 0) throw new Error("原文に選択箇所がない");
      el.scrollIntoView({ block: "nearest" });
      window.getSelection().setBaseAndExtent(node,start+text.length,node,start);
      return el.getBoundingClientRect().top;
    }, text);
    await page.locator(".selection-quote").waitFor();
    const endY = await page.locator(selector).evaluate(el => el.getBoundingClientRect().top);
    if (Math.abs(startY - endY) > 0.5) throw new Error("引用ボタンで読んでいる行が移動");
    if ((await page.evaluate(() => getSelection()?.toString())) !== text) throw new Error("引用位置が動いた");
  };
  await open("report-quote");
  await check("report-overview",'[data-ticket="8"] .tcard-focus-text');
  const end = "販売可能数に戻らないことを確認しました。";
  const card = await page.locator('[data-ticket="8"] .tcard-focus-text').innerText();
  if (!card.endsWith(end + "…")) throw new Error("一覧に結論の末尾がない " + card);
  await click(".board-updates summary");
  const digest = await page.locator(".update-ticket").innerText();
  if (!digest.includes(end) || digest.includes("毎朝6時")) throw new Error("更新欄に要点の欠落または本文の再掲");
  await click(".update-ticket");
  await check("report-dense", ".result-body summary");
  const lead = page.locator(".result-report .drawer-focus-text");
  if (await lead.innerText() !== card.slice(0,-1)) throw new Error("詳細に一覧と同じ結論がない");
  await click(".result-body summary");
  const quote = "在庫の反映は毎朝6時です。";
  await select(".result-body p",quote);
  await check("report-source",".selection-quote");
  await page.keyboard.press("Escape");
  await page.locator(".selection-quote").waitFor({state:"hidden"});
  if (!await page.locator(".result-body p").isVisible()) throw new Error("選択を解除したらチケットごと閉じた");
  await select(".result-body p",quote);
  await page.keyboard.press("Alt+Enter");
  await check("report-consult",".composer textarea:focus");
  if (!(await page.locator(".composer-target").innerText()).includes("#8") ||
      (await page.locator(".composer textarea").inputValue()).trim() !== "完了報告からの引用\n> "+quote ||
      await page.locator(".chat-log .msg-user").count()) throw new Error("完了後の引用が別件または送信済みになった");

  await open();
  await button("PR");
  await button("api#120 のレビュー結果を見る");
  await button("レビュー #31");
  await click(".pre-merge .result-body summary");
  await select(".pre-merge .result-body p","旧クライアント");
  await check("review-source",".drawer-head .selection-quote");
  await button("引用して相談");
  if (!(await page.locator(".composer-target").innerText()).includes("#31") ||
      !(await page.locator(".composer textarea:focus").inputValue()).includes("> 旧クライアント"))
    throw new Error("レビューの引用が相談欄にない");

  await open("reply-excerpt");
  await ticket(13);
  const input = page.locator(".drawer textarea[data-jump=reply]");
  const question = "受取日はどう確認できますか？";
  await input.fill(question);
  await click(".from-worker .brief-long summary");
  const exact = "1件は受取日の指定待ちです。";
  await page.locator(".from-worker p[data-quote-source]").evaluate(el => {
    const start = el.closest(".from-worker").querySelector("time").firstChild;
    window.getSelection().setBaseAndExtent(start,0,el.firstChild,3);
  });
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  if (await page.locator(".selection-quote").count()) throw new Error("本文外を含めて引用できる");
  await select('.from-worker p[data-quote-source]',exact);
  await check("worker-source",".selection-quote");
  if (await page.locator(".from-worker .reply-to:visible").count()) throw new Error("引用と返信の操作が重複");
  await button("選択箇所に返信");
  await check("worker-excerpt",".reply-quote");
  if (await input.inputValue() !== question || (await page.locator(".selected-excerpt p").innerText()) !== exact ||
      await page.locator(".brief-pending").count() || !(await page.locator(".from-worker").innerText()).includes("未読"))
    throw new Error("選択だけで質問、未読、または引用範囲が変わった");
  if (await page.locator(".from-worker .reply-to:visible").count() ||
      await page.locator(".reply-actions .btn-primary").innerText() !== "返信する")
    throw new Error("引用した後に同じ返答に対する操作が重複");
  await input.press("Control+Enter");
  await click(".brief-pending .quoted-reply summary");
  await check("worker-cited",".brief-pending .quoted-reply p");
  if (await page.locator(".brief-pending .quoted-reply p").innerText() !== exact ||
      !(await page.locator(".brief-pending").innerText()).includes(question) ||
      (await page.locator(".from-worker").innerText()).includes("未読"))
    throw new Error("送信登録後の引用、本文、または既読が一致しない");

  await open("reply-excerpt");
  await ticket(13);
  // 複数行の要約と本文が一緒に現れると、後から要約が消えて読んでいた行が上に動く。
  // 最初の描画から観測し、クリック後の待機で隠さない。キーボードでの開閉も確認する。
  const summary = page.locator(".from-worker .brief-long summary");
  await summary.focus();
  await summary.press("Enter");
  await page.locator(".from-worker .brief-long[open] > p").waitFor();
  await summary.press("Space");
  await page.locator(".from-worker .brief-long[open] > p").waitFor({state:"hidden"});
  const positions = await summary.evaluate(async el => {
    const body = el.parentElement.querySelector("p");
    el.click();
    await Promise.resolve();
    const samples = [];
    for (let i = 0; i < 5; i++) {
      if (!body.getClientRects().length || el.innerText.trim() !== "折りたたむ")
        throw new Error("返答を展開した時に要約が残る、または本文がない");
      samples.push(body.getBoundingClientRect().top);
      await new Promise(resolve => requestAnimationFrame(resolve));
    }
    return samples;
  });
  if (Math.max(...positions) - Math.min(...positions) > 0.5) throw new Error("展開後に返答の行が移動 " + positions.join(","));
  await select('.from-worker p[data-quote-source]',exact);
  await button("選択箇所に返信");
  await input.fill(question);
  await page.evaluate(() => window.dispatchEvent(new Event("report-arrived")));
  await check("finished-excerpt",".finished-draft .btn-primary");
  if ((await page.locator(".from-worker").innerText()).includes("出荷済みは38件") ||
      !(await page.locator(".from-worker").innerText()).includes(" · 完了報告と同じ内容"))
    throw new Error("同じ完了報告を返答欄にも再掲したか、返答と報告の関係が消えた");
  const kept = await page.locator(".finished-draft p").innerText();
  if (!kept.includes(question) || !kept.includes("> "+exact) || !kept.includes("52") || kept.includes("38件") || await input.count())
    throw new Error("作業が完了したとき、書きかけの質問と選択した箇所を一緒に保管できない");
  await click(".finished-draft .btn-primary");
  const transferred = await page.locator(".composer textarea:focus").inputValue();
  if (transferred !== kept || !(await page.locator(".composer-target").innerText()).includes("#13"))
    throw new Error("完了後の相談に選択した引用を引き継げない");
  const ticketText = await page.locator('[data-ticket="13"]').first().innerText();
  if (ticketText.split("出荷済みは38件").length !== 2 || !ticketText.includes("未読の返答 1件") ||
      ticketText.includes("受取日の指定待ち"))
    throw new Error("相談を開いた後に完了欄で報告と返答が重複したか未読件数が消えた");
}
