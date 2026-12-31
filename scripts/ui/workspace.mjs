// 開始・再開の呼び先と、作成を繰り返さず実際の作業場所へ戻れることを確認する。
export async function checkWorkspace({page,open,check,click,button,ticket}) {
  const choose = page.locator(".workspace-choice input");
  const draft = page.locator(".drawer textarea[data-jump=reply]");
  const submit = page.locator(".reply-actions button[type=submit]");
  const actions = () => page.evaluate(() => window.workspaceActions);
  const location = ".workspace-location summary";
  const begin = async scene => {
    await open(scene);
    await ticket(45);
  };
  await begin("workspace-start");
  await check("workspace-start", ".workspace-choice label");
  if (await choose.isChecked() || await submit.innerText() !== "本文のまま開始" || !await submit.isEnabled())
    throw new Error("新規チケットで作業場所の選択か追記が必須になっている");
  await page.emulateMedia({ reducedMotion:"no-preference" });
  await choose.check();
  await check("workspace-selected", ".workspace-preview");
  const preview = await page.locator(".workspace-preview").innerText();
  if (!["main","D:/books/shop","D:/books/worktrees/ticket-45","belph/ticket-45","未コミットの変更は含みません"].every(s => preview.includes(s)) ||
      (await actions()).attempts) throw new Error("専用の作業場所を選択しただけで着手したか、作成先と起点を確認できない");
  await button("専用の作業場所で開始");
  await check("workspace-running", location);
  if (!(await page.locator(".drawer-focus-text").innerText()).includes("販売できる在庫数に戻す")) throw new Error("初回実行に依頼内容がない");
  const started = await actions();
  if (started.attempts !== 1 || started.calls.length !== 1 || started.calls[0].args[2] !== "" ||
    started.calls[0].args[3].root !== "D:/books/worktrees/ticket-45" || await choose.count() || await page.locator(".drawer-diff-summary").count())
    throw new Error("開始の二重送信、選択と実行先の不一致、未変更の差分表示");
  await click(location);
  await check("workspace-location", ".workspace-location dd");
  // システムのクリップボードを変更せず、コピー操作の値を検査する。
  await page.evaluate(() => {
    window.copied = [];
    Object.defineProperty(navigator, "clipboard", { value:{ writeText:async text => { window.copied.push(text); } } });
  });
  await button("フォルダーをコピー");
  await button("ブランチをコピー");
  if (await page.evaluate(() => window.copied.join("|")) !== "D:/books/worktrees/ticket-45|belph/ticket-45")
    throw new Error("コピーした作業場所が表示と一致しない");
  await page.emulateMedia({ reducedMotion:"reduce" });
  await click(".drawer-tools summary");
  await button("停止");
  await check("workspace-restart", location);
  if (await submit.count() !== 1 || await submit.innerText() !== "同じ場所で再開" || !await submit.isEnabled())
    throw new Error("手動停止後、未入力の状態で同じ場所に戻る操作が一つに定まらない");
  await draft.fill("返品した商品の在庫を再確認");
  if (await submit.innerText() !== "指示して再開") throw new Error("再開指示の送信先が不明");
  await draft.fill("");
  await button("同じ場所で再開");
  await page.locator(".drawer-running .workspace-location summary").waitFor();
  const resumed = await actions();
  if (resumed.attempts !== 1 || resumed.calls.length !== 2 || resumed.calls[1].method !== "messageTask" || resumed.calls[1].args[1] !== "続きから再開" ||
      !(await page.locator(location).textContent()).includes("belph/ticket-45"))
    throw new Error("再開時に作業場所が変わったか、別の場所の作成を要求");

  await begin("workspace-error");
  await choose.check();
  await draft.fill("予約済みの在庫は除外");
  await submit.click();
  await page.locator(location).waitFor();
  await check("workspace-error", ".drawer .inline-error");
  if (await draft.inputValue() !== "予約済みの在庫は除外" || await choose.count() || !await submit.isEnabled())
    throw new Error("作成後の起動失敗で下書きが消えたか、再作成が必要");
  await submit.click();
  await page.locator(".drawer-running .workspace-location summary").waitFor();
  if ((await actions()).attempts !== 1) throw new Error("下書きを再送した時に作業場所を二重作成");

  await begin("workspace-detected");
  await click(location);
  await check("workspace-detected", ".workspace-location dd");
  await begin("workspace-missing");
  await check("workspace-missing", ".workspace-problem .btn");
  if (!(await page.locator(".drawer-focus-text").innerText()).includes("専用の作業場所を確認できません") ||
      !(await page.locator(".workspace-problem").innerText()).includes("stock-checkout-for-online-and-store-orders-45"))
    throw new Error("復旧に必要な確認先と停止理由が分からない");
  if (await submit.count() || (await actions()).calls.length) throw new Error("見つからない専用作業先から無断で再開");
  await open("workspace-start");
  await ticket(16);
  await check("workspace-plain", ".reply-actions button");
  if (await choose.count()) throw new Error("対象外のチケットに作業場所の選択が出ている");
  await button("本文のまま開始");
  await page.locator(".drawer-running").waitFor();
  const plain = await actions();
  if (plain.attempts !== 1 || plain.calls[0].args[3] !== null || plain.calls[0].args[2] !== "") throw new Error("本文だけで開始していない");
}
