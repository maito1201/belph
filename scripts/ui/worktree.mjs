// 承認に必要なのは、誰がどの仕事で何を変更するかと、実際のコマンドの対応。
const title = "新しいブランチで作業ツリーを作成";
const verify = "作業ツリーと変更ファイルを確認";
const add = "git -C D:/books/shop -c core.autocrlf=input worktree add -b stock D:/books/stock main";
const steps = "git worktree list\ngit rev-parse --show-toplevel\ngit status --short";
function command(body) {
  return '"C:\\\\WINDOWS\\\\System32\\\\WindowsPowerShell\\\\v1.0\\\\powershell.exe" -Command \'' + body + "'";
}

export async function checkWorktree({ page, open, check: capture, click, ticket }) {
  // 初期表示だけでなく、履歴で自動的に移動したあとの上下にも半端な行を残さない。
  async function check(name, selector) {
    await capture(name, selector);
    const cut = await page.evaluate(() => {
      const body = document.querySelector(".drawer-body:not([hidden])");
      if (!body) return [];
      const {top, bottom} = body.getBoundingClientRect();
      return [...body.querySelectorAll("summary, textarea, button")].flatMap(el => {
        // 閉じた details の中にレイアウト座標だけを持つ要素が残ることがある。
        if (!el.checkVisibility({ visibilityProperty:true })) return [];
        const box = el.getBoundingClientRect();
        if (!box.width || !box.height || box.bottom <= top || box.top >= bottom) return [];
        return box.top < top || box.bottom > bottom ? [[el.textContent, box.top, box.bottom, top, bottom]] : [];
      });
    });
    if (cut.length) throw new Error(name + " の上下端で見切れた操作 " + JSON.stringify(cut));
  }
  const row = page.locator(".approval-ticket");
  const summary = page.locator(".appr-summary");
  const subject = page.locator(".appr-subject");
  const permit = page.locator(".appr-actions .btn-primary");
  const calls = () => page.evaluate(() => window.gitDecisions.map(c => c.args));
  await open("git-list");
  await check("worktree-list", ".approval-ticket .tcard-focus-text");
  if (!(await row.innerText()).includes("作業ツリーの一覧を確認") || !(await row.innerText()).includes("D:/books/shop"))
    throw new Error("一覧取得と作成の区別がつかない");
  await open("git-worktree");
  await check("worktree-board", ".approval-ticket .tcard-sub");
  const line = await row.innerText();
  if (!line.includes(title) || !line.includes("作成先　D:/books/stock") || line.includes("PowerShell") || await permit.count())
    throw new Error("一覧で作成先を確認できないか、原文を読む前に許可できる");
  await click(".board-updates > summary");
  await check("worktree-updates", ".update-ticket .update-question");
  const question = await page.locator(".update-ticket .update-question").innerText();
  if (!question.includes(title) || !question.includes("D:/books/stock") || question.includes("PowerShell") ||
      (await page.locator(".update-ticket").innerText()).includes("操作の承認待ち"))
    throw new Error("更新一覧で作成対象が変わった");
  await ticket(13);
  await check("worktree-create", ".appr-subject");
  if (await summary.textContent() !== command(add) || !(await subject.innerText()).includes("D:/books/stock") ||
    !/ブランチ\s+stock · 起点\s+main · 作業フォルダー\s+D:\/books\/shop/.test(await page.locator(".appr-change").innerText()) ||
    await page.locator(".appr-detail[open],.appr-location").count() ||
    !(await page.locator(".appr-detail pre").textContent()).includes("proposedExecpolicyAmendment") || (await calls()).length)
    throw new Error("作成の対象・起点と原文が一致しないか、重複表示または許可済み");
  // React が同じ座標で別の申請を表示しても、最初の許可を引き継がない。
  await permit.click();
  await page.locator(".appr-operation strong").filter({hasText:verify}).waitFor();
  if (await permit.isEnabled() || (await calls()).length !== 1) throw new Error("次の申請の即時許可が可能");
  await page.locator(".appr-actions .btn-primary:enabled").waitFor();
  await check("worktree-verify", ".appr-summary");
  if (await summary.textContent() !== command(steps) || !(await subject.innerText()).includes("D:/books/stock") ||
      await page.locator(".appr-change").count() || (await page.locator(".appr-operation").innerText()).includes("作成"))
    throw new Error("確認操作に前の作成内容が残っている");
  await click(".appr-actions .btn-ghost");
  await page.locator(".appr-actions .btn-danger").click();
  const result = await calls();
  if (result.length !== 2 || result[0][0] !== "git-create" || !result[0][1] || result[1][0] !== "git-verify" || result[1][1] ||
    result.some(args => args[3])) throw new Error("許可した操作と却下した操作が異なる");
  await page.getByText("作業履歴", { exact:true }).click();
  const history = page.locator(".ev-decision");
  await history.nth(1).waitFor();
  await check("worktree-history", ".ev-decision summary");
  const [last, first, ...rest] = await history.allInnerTexts();
  if (rest.length || !last.includes("却下") || !last.includes(verify) || !first.includes("許可") ||
      !first.includes(title) || !first.includes("D:/books/stock") || first.includes("PowerShell") ||
      (await page.locator(".timeline").innerText()).includes("承認待ち"))
    throw new Error("承認履歴の判断と対象が一致しないか、済んだ申請が残った");
  await history.last().locator("summary").click();
  await check("worktree-history-open", ".ev-decision details[open] pre");
  if (await history.last().locator("pre").textContent() !== command(add) ||
      (await calls()).length !== 2 || await permit.count()) throw new Error("許可した原文を照合できないか履歴で再実行可能");
  await open("git-path");
  await ticket(13);
  await check("worktree-path",".appr-subject");
  if ((await summary.textContent()).length !== 191 || !(await subject.innerText()).includes("D:/projects/books/retail/stock-returns") ||
      !/Git の実行場所\s+D:\/store\/books\/shop$/u.test(await page.locator(".appr-change").innerText()) ||
      !(await page.locator(".appr-location").innerText()).includes("D:/store/books/shop/inventory"))
    throw new Error("作成先、Git の実行場所、作業フォルダーを識別できない");
  await open("git-extra");
  await ticket(13);
  await check("worktree-extra", ".appr-subject");
  if (await subject.textContent() !== "書き込み先　D:/books/stock" || !await permit.isVisible() ||
      await page.locator(".appr-operation").getByText(title).count()) throw new Error("追加の書き込み先を確認できない");
  await click(".appr-detail summary");
  const raw = await page.locator(".appr-detail pre").innerText();
  if (!(await page.locator(".appr-operation").innerText()).includes("追加権限") ||
      !raw.includes("D:/books/stock") || !raw.includes("write") || raw.indexOf("additionalPermissions") > raw.indexOf("command"))
    throw new Error("追加の書き込み範囲が見えない");
  await open("git-unknown");
  await ticket(13);
  await check("worktree-unknown", ".appr-raw");
  if (!(await page.locator(".appr-raw").innerText()).includes("network") || await subject.count())
    throw new Error("一部だけ判別した権限を全体として表示した");
  await open("git-mixed");
  await ticket(13);
  await check("worktree-mixed", ".appr-summary");
  if (await subject.count() || await summary.textContent() !== command("git worktree list\npnpm run update-stock") ||
      !(await page.locator(".appr-operation").innerText()).includes("コマンド実行"))
    throw new Error("複数の操作の一部だけを見て作業ツリーの確認と表示");
}

export async function checkMiniWorktree({ page, open, check }) {
  await open("mini-worktree");
  const allow = page.locator(".mini-approval__actions .btn-primary");
  const content = page.locator(".mini-approval__summary");
  const input = page.locator(".mini-approval__input");
  const checkEdges = async () => {
    const clipped = await input.evaluate(el => {
      const box = el.getBoundingClientRect();
      const top = box.top + el.clientTop, bottom = top + el.clientHeight;
      const left = box.left + el.clientLeft, right = left + el.clientWidth;
      const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
      const range = document.createRange();
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (!node.data.trim() || !node.parentElement.checkVisibility({opacityProperty:true, visibilityProperty:true})) continue;
        range.selectNodeContents(node);
        for (const r of range.getClientRects()) {
          // スクロールで完全に隠れた行は除き、境界をまたぐ文字だけを検出する。
          if (!r.width || !r.height || r.bottom <= top || r.top >= bottom || r.right <= left || r.left >= right) continue;
          if (r.top < top || r.bottom > bottom || r.left < left || r.right > right) {
            return { element:node.parentElement.className, input:[left,top,right,bottom], text:[r.left,r.top,r.right,r.bottom] };
          }
        }
      }
    });
    if (clipped) throw new Error("ミニの承認欄の境界で文字が欠けている " + JSON.stringify(clipped));
  };
  await page.locator(".mini-approval__actions .btn-primary:enabled").waitFor();
  await check("mini-worktree",".mini-approval__subject");
  await checkEdges();
  if (await content.textContent() !== command(add) ||
    !(await page.locator(".mini-approval__operation").innerText()).includes(title) ||
    !(await page.locator(".mini-approval__subject").innerText()).includes("D:/books/stock"))
    throw new Error("ミニで作成先かコマンドが欠落");
  await open("mini-worktree-path");
  await page.locator("#mini-read-more").waitFor();
  await check("mini-worktree-path","#mini-read-more");
  await checkEdges();
  if (await allow.isEnabled() || (await content.textContent()).length !== 191 ||
      !(await page.locator(".mini-approval__cwd").innerText()).includes("D:/store/books/shop/inventory"))
    throw new Error("作業先の表示が欠落したか、コマンドの途中で許可できる");
  await input.focus();
  await page.keyboard.press("End");
  await page.locator(".mini-approval__actions .btn-primary:enabled").waitFor();
  await check("mini-worktree-path-end",".mini-approval__summary");
  await checkEdges();
  await open("mini-worktree-long");
  await page.locator("#mini-read-more").waitFor();
  await page.locator(".mini-approval__actions .btn-ghost:enabled").first().waitFor();
  await check("mini-worktree-long", "#mini-read-more");
  await checkEdges();
  if (await allow.isEnabled()) throw new Error("コマンドが隠れたまま許可できる");
  await input.focus();
  await page.keyboard.press("End");
  await page.locator(".mini-approval__actions .btn-primary:enabled").waitFor();
  await check("mini-worktree-end", ".mini-approval__summary");
  await checkEdges();
  if (await content.textContent() !== command(add) || await page.evaluate(() => window.gitDecisions.length))
    throw new Error("原文の末尾を読めないか、読む操作で許可が実行された");
}
