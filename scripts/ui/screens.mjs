import { checkWorktree, checkMiniWorktree } from "./worktree.mjs";
import { checkEngine, checkNodeZoom } from "./engine.mjs";
import { checkWorkspace } from "./workspace.mjs";
import { checkDiff } from "./diff.mjs";
import { checkQuotes } from "./quotes.mjs";
import { checkReservations } from "./reservations.mjs";
import { checkBoardContext, checkColumns, checkInitialBoard, checkQuietReturn } from "./kanban.mjs";
import { checkDevelopment, checkDevelopmentEdges } from "./development.mjs";
import { checkPriority } from "./priority.mjs";
import { checkComposition } from "./ime.mjs";
import { checkApprovalReturn } from "./approvalReturn.mjs";

// 状態を開く操作と、そこで読めるべき情報。必須要素が消えた画面は失敗にする。
export async function visit(group, {page, open, check}) {
  const click = selector => page.locator(selector).first().click();
  const button = name => page.getByRole("button", { name, exact:true }).first().click();
  const ticket = id => click('[data-ticket="' + id + '"]');
  if (group === "worktree") return checkWorktree({page,open,check,click,ticket});
  if (group === "workspace") return checkWorkspace({page,open,check,click,button,ticket});
  if (group === "diff") return checkDiff({page,open,check,click,button,ticket});
  if (group === "quotes") return checkQuotes({page, open, check, click, button, ticket});
  if (group === "reservations") return checkReservations({page, open, check});
  if (group === "mini") {
    for (const scene of ["mini-throttled","mini-retry"]) {
      await open(scene);
      const manual = scene === "mini-throttled";
      await check(scene,manual ? ".mini-bubble--pause .mini-resume" : ".mini-bubble--retry .mini-retry-at");
      const text = await page.locator(".mini-bubble").innerText();
      if (!text.includes("#13") || text.includes("回答") || (manual ? !text.includes("予約なし") : !text.includes("再試行"))) {
        throw new Error("ミニの判断と再開予定が区別できない");
      }
    }
    await open("mini-running");
    await check("mini-running",".mini-bubble--headline .mini-line");
    if (await page.locator(".mini-stats").count() || (await page.locator(".mini-line").innerText()) !== "実行中 1件")
      throw new Error("小窓が見出しと同じ件数を繰り返す");
    for (const [scene, count] of [["mini-quiet","送信待ち 1件"], ["mini-await","返答待ち 1件"]]) {
      await open(scene);
      await check(scene,'.mini-quiet-count');
      const text = await page.locator('.mini-bubble--quiet .mini-open-ticket[data-ticket="13"]').innerText();
      if (!text.includes(count) || !text.includes("実行役の更新なし")) throw new Error("更新が途絶えた仕事の送信状況が不明");
    }
    await open("mini-difference");
    await check("mini-difference", '.mini-open-ticket[data-ticket="18"] .mini-difference');
    const difference = await page.locator(".mini-difference").innerText();
    if (!["却下時と内容が異なります", "新刊の在庫.csv", "#18", "ほかに要対応 1件"].every(label => difference.includes(label)))
      throw new Error("小窓で内容の違い、対象、ほかの判断件数がわからない");
    await open("mini-source");
    await check("mini-source", '.mini-open-ticket[data-ticket="18"] .mini-difference');
    const source = await page.locator(".mini-difference").innerText();
    if (!["報告の根拠が完了時と違います", "新刊の在庫.csv", "#18", "ほかに要対応 1件"].every(label => source.includes(label))
        || source.includes("却下時と内容が異なります")) throw new Error("小窓で読み取りの不一致とファイルの変化を混同");
    await open("mini-delivery");
    await check("mini-delivery",".mini-delivery-count");
    if ((await page.locator(".mini-delivery-count").innerText()) !== "未送信 1件 · 受信未確認 1件" ||
        !(await page.locator(".mini-delivery").innerText()).includes("#13") || await page.locator(".mini-approval").count())
      throw new Error("小窓で未送信と受信未確認が区別できない");
    await open("mini-reserve");
    await check("mini-reserve",".mini-retry-at .mini-text");
    if (!/\d\d:\d\d 以降に1回だけ再開/.test(await page.locator(".mini-retry-at").innerText()))
      throw new Error("小窓で予約時刻と回数を確認できない");
    await open("mini-reopened-unknown");
    await check("mini-reopened-unknown", '.mini-open-ticket[data-ticket="13"] .mini-resume-note');
    if (await page.locator(".mini-resume-note").innerText() !== "更新時刻未定 · 予約なし" ||
        await page.locator(".mini-retry-at").count())
      throw new Error("再起動後の小窓で更新時刻未定と再開予約を区別できない");
    for (const [scene, id] of [["mini-mixed", 9], ["mini-late", 13]]) {
      await open(scene);
      const target = '.mini-open-ticket[data-ticket="' + id + '"]';
      await check(scene, target);
      const text = await page.locator(target).innerText();
      if (await page.locator(".mini-open-ticket").count() !== 1) throw new Error("小窓で仕事への入口が重複");
      if (scene === "mini-mixed") {
        if (!text.includes("未出荷の予約分も今週の売上に含めますか？") || !text.includes("判断待ち 1件") || !text.includes("再開の確認 2件"))
          throw new Error("停止中の仕事が本人への問いに混ざっている");
      } else if (!text.includes("利用枠の更新が間に合いません") || !/予約期限 .*\d\d:\d\d/.test(text) ||
          !/更新予定 .*\d\d:\d\d/.test(text) || /他 \d件|自動再試行|1回だけ再開/.test(text))
        throw new Error("予約期限を過ぎる更新予定が通常の再開予約に混ざっている");
      await page.locator(target).press("Enter");
      await page.locator('.drawer[aria-label^="#' + id + ' "]').waitFor();
    }
    await checkMiniWorktree({page,open,check});
    await open("mini-long-command");
    const scroll = page.locator(".mini-approval__input");
    await page.locator("#mini-read-more").waitFor();
    await page.locator(".mini-approval__actions .btn-ghost:enabled").first().waitFor();
    await check("mini-long-command", "#mini-read-more");
    const allow = page.locator(".mini-approval__actions .btn-primary");
    if (await allow.isEnabled()) throw new Error("読めないコマンドを許可できる");
    await scroll.focus();
    await page.keyboard.press("End");
    await page.locator(".mini-approval__actions .btn-primary:enabled").waitFor();
    if (!(await page.locator(".mini-approval__summary").textContent()).endsWith("--order=18")) throw new Error("ミニでコマンドの末尾が欠落");
    await check("mini-command-end", ".mini-approval__actions .btn-primary:enabled");
    for (const scene of ["mini-file", "mini-command"]) {
      await open(scene);
      await page.locator(".mini-approval__actions .btn-primary:enabled").waitFor();
      await check(scene, ".mini-approval__summary");
      const value = await page.locator(".mini-approval__summary").textContent();
      if (value !== (scene === "mini-file" ? "D:\\書店\\仕入れ\\新刊の在庫.csv" : "pnpm test-orders\npnpm test-returns")) {
        throw new Error("ミニで対象のパスまたはコマンドが欠落");
      }
    }
    await open("mini-file");
    await page.locator(".mini-approval__read input:enabled").waitFor();
    if (await page.locator(".mini-approval__read input").isChecked()) throw new Error("ミニで再読み込みの既定が許可");
    await click(".mini-approval__read input");
    await check("mini-scope", ".mini-approval__read p");
    if (await page.locator(".mini-approval__actions button").evaluateAll(nodes =>
      new Set(nodes.map(n => n.getBoundingClientRect().top)).size !== 1)) throw new Error("再読み込みを選ぶと操作が段落ち");
    await page.locator(".mini-approval__actions .btn-primary:enabled").waitFor();
    await button("再読み込みも許可");
    await page.locator(".mini-approval__actions .btn-primary:enabled").waitFor();
    if (await page.locator(".mini-approval__read").count() || !(await page.locator(".mini-approval__filename").innerText()).includes("予約")) {
      throw new Error("ミニで別の操作まで許可した");
    }
    await open("mini-reread");
    await page.locator(".mini-approval__actions .btn-primary:enabled").waitFor();
    await check("mini-reread", ".previous-decision blockquote");
    if (await page.locator(".mini-approval__operation").innerText() !== "今回は読み取り" ||
        !(await page.locator(".previous-decision").innerText()).includes("アクセスを却下") ||
        await page.locator(".mini-approval__read input").isChecked()) throw new Error("ミニの再申請で前の判断を混同");
    await open("mini-write");
    await page.locator(".mini-approval__actions .btn-primary:enabled").waitFor();
    await check("mini-write", ".mini-approval__plan");
    if (!(await page.locator(".mini-approval__plan").textContent()).endsWith("集計表に書き込みます。") ||
        await page.locator(".mini-approval__read,.mini-approval__scope").count()) throw new Error("ミニで書き込みの理由が不正");
    await open("mini-edit");
    await page.locator(".mini-approval__actions .btn-primary:enabled").waitFor();
    if (await page.locator(".mini-approval__plan").textContent() !== "実行役返品分を引いた在庫数に直します。") {
      throw new Error("今回の編集理由と申告者がわからない");
    }
    await check("mini-edit", ".mini-approval__operation");
    if (!await page.locator(".mini-approval__scope").evaluate(n =>
      n.textContent?.includes("再読み込み") && n.clientHeight <= Math.ceil(parseFloat(getComputedStyle(n).lineHeight)))) {
      throw new Error("ミニで再確認の理由を1行で読めない");
    }
    if (!(await page.locator(".mini-approval__operation").innerText()).includes("編集") || await page.locator(".mini-approval__read").count()) {
      throw new Error("ミニで読み取りと編集を混同");
    }
    await button("理由を添える");
    await page.locator(".mini-approval__reason").fill("在庫表は変更せず、差を報告してください");
    const compare = page.locator(".mini-approval__compare input");
    if (await compare.isChecked()) throw new Error("ミニで本人の指定なしに照合が有効");
    await compare.check();
    await check("mini-compare", ".mini-approval__compare");
    await button("却下して送信");
    await compare.waitFor({state:"detached"});
    for (const scene of ["mini-approval", "mini-question", "mini-idle"]) {
      await open(scene);
      if (scene === "mini-approval") await page.locator(".mini-approval__actions .btn-primary:enabled").waitFor();
      await check(scene, ".mini-bubble:not(.mini-bubble--loading)");
      if (scene === "mini-approval") {
        if (await page.locator(".mini-approval__detail summary").count()) throw new Error("ミニでコマンドを重複表示");
        await button("理由を添える");
        await page.locator(".mini-approval__reason").fill("返品テストを先に実行してください");
        await check("mini-reject", ".mini-approval__reason");
      }
    }
  }
  if (group === "board") {
    await open("no-intervention");
    await checkBoardContext(page, true, false);
    await open("few-busy");
    await checkBoardContext(page, true);
    await ticket(9);
    await checkBoardContext(page);
    await page.keyboard.press("Escape");
    await button("アシスタント");
    await checkBoardContext(page);
    await button("アシスタント");
    await checkBoardContext(page, true);
    await ticket(9);
    await button("ボード");
    await checkBoardContext(page, true);
    await button("アシスタント");
    await button("ボード");
    await checkBoardContext(page, true);
    await open();
    await check("board", ".attention-list .tcard-answer");
    await checkInitialBoard(page, "board");
    await page.evaluate(() => {
      window.reducedMotionEvents = [];
      document.addEventListener("animationstart", e => window.reducedMotionEvents.push(e.animationName));
    });
    await ticket(13);
    await check("running", ".drawer-focus-text");
    if (await page.evaluate(() => window.reducedMotionEvents.some(name =>
      ["enter-panel", "locate-ticket", "status-change"].includes(name)))) {
      throw new Error("視差効果を減らす設定で詳細が動いた");
    }
    if (await page.locator(".drawer-diff-summary").count()) throw new Error("変更なしの差分");
    if (await page.locator('[data-ticket="12"]').count() !== 1) throw new Error("承認待ちが重複または欠落");
    await click(".drawer-tools summary");
    await check("actions", ".drawer-actions .btn");
    await button("アシスタントに相談");
    await check("consult", ".composer textarea");
    await ticket(9);
    await check("question", ".decision-choice");
    await click(".decision-choice");
    await check("answer", ".drawer textarea");
    await click(".drawer-diff-summary");
    await check("single-file", ".diff-single");
    await button("差分を閉じる");
    await button("詳細を閉じる");
    await ticket(12);
    await check("approval", ".drawer .appr-actions");
    await button("却下");
    await check("reject", '[aria-label="却下の理由（任意）"]');
    await button("却下を取り消す");
    if (await page.locator(".drawer .appr-detail summary").count()) throw new Error("全文の見えるコマンドの重複");
    await open("command");
    await ticket(12);
    await check("command", ".drawer .appr-summary");
    if ((await page.locator(".drawer .appr-summary").textContent()) !== "pnpm test-orders && pnpm test-returns" ||
        await page.locator(".drawer .appr-detail summary").count()) throw new Error("コマンドの欠落または重複");
    await click(".drawer-diff-summary");
    await check("changes", ".diff-files");
    await button("差分を閉じる");
    await click(".drawer .appr-actions .btn-primary");
    await click(".drawer-diff-summary");
    await click(".diff-line-add .diff-ask");
    await check("line-question", ".diff-comment textarea");
    await button("差分を閉じる");
    await button("詳細を閉じる");
    await ticket(35);
    await check("review", ".review-decision");
    await button("マージ可と判定…");
    await check("confirm", ".manual-review");
    for (const withDraft of [false, true]) {
      await open("followup");
      await ticket(13);
      const input = page.locator("textarea[data-jump=reply]");
      const draft = "除外した予約の内訳も確認してください。";
      await page.locator(".from-worker").waitFor();
      if (withDraft) {
        await input.fill(draft);
        await click(".from-worker .reply-to");
      } else {
        await click(".drawer-more summary");
        await click(".drawer-more:last-of-type summary");
        await page.locator(".drawer-body").evaluate(el => { el.scrollTop = el.scrollHeight; });
      }
      await page.evaluate(() => window.dispatchEvent(new Event("worker-question")));
      await check(withDraft ? "question-with-draft" : "question-arrived", ".decision-choice");
      if (!(await page.locator(".drawer-focus-text").innerText()).includes("入荷予定日") ||
          !(await page.locator(".brief-facts").innerText()).includes("4件") ||
          !await page.locator(".task-brief form ~ .brief-messages .from-worker").filter({hasText:"未読"}).count())
        throw new Error("到着した質問と根拠より先に以前の返答があるか、未読が消えた");
      if (withDraft) {
        if (await input.inputValue() !== draft || !await input.evaluate(el => el === document.activeElement) ||
            await page.locator(".reply-quote").count() || await page.locator(".reply-actions button").isEnabled())
          throw new Error("新しい質問の前の入力・焦点が失われたか、古い引用・草稿を送信できる");
        await button("下書きを引き継ぐ");
        if (await input.inputValue() !== draft || !await page.locator(".reply-actions button").isEnabled() ||
            !await input.evaluate(el => el === document.activeElement))
          throw new Error("確認後も今の質問に下書きを引き継げない");
      } else {
        await click(".decision-choice");
        if (await input.inputValue() !== "入荷予定日を表示") throw new Error("質問後に回答案を選べない");
      }
    }
    await open("long");
    await check("long-board", ".attention-list .tcard-answer");
    await checkInitialBoard(page, "long-board");
    await ticket(9);
    await check("long-question", ".drawer-focus-text");
    await click(".decision-choice");
    await check("long-answer", ".reply-actions button");
    await button("詳細を閉じる");
    await ticket(12);
    await check("long-approval", ".drawer .appr-actions");
    await open("review-reported");
    const reviewLabel = "レビュー完了 · マージ前に人の確認あり";
    const review = '.bcol-done [data-ticket="31"]';
    const update = '.update-ticket[data-ticket="31"]';
    await page.locator(review + " .tcard-focus-text").filter({hasText:reviewLabel}).waitFor();
    await check("review-reported", review);
    if ((await page.locator(review).innerText()).includes("マージ可")) throw new Error("完了欄で過去の報告を現在の PR の可否として示している");
    await click(".board-updates summary");
    await check("review-update", update);
    if ((await page.locator(update + " .update-question").innerText()) !== reviewLabel || (await page.locator(update).innerText()).includes("マージ可"))
      throw new Error("更新欄のレビュー結果と PR に残る確認事項が一致しない");
    await click(update);
    await page.locator(".pre-merge .btn-primary").waitFor();
    if (await page.locator(update + " .update-question").count() || !(await page.locator(".pre-merge .drawer-focus-text").innerText()).includes("本番の Remote Config"))
      throw new Error("更新欄から PR の確認事項に直接移れないか、同じ内容が一覧に重複した");
    await open("review-unconfirmed");
    await ticket(31);
    await check("review-unconfirmed", ".pre-merge .result-body summary");
    if (!(await page.locator(".pre-merge .drawer-focus-text").innerText()).includes("未確認") ||
        /マージ可|マージ前に確認|本番の Remote Config/.test(await page.locator(".drawer-body").innerText()) ||
        await page.locator(".pre-merge .btn-primary").count()) throw new Error("前の変更に対するレビューから今回の PR の可否を推測した");
    await page.getByText("チケット情報と段階", {exact:true}).click();
    const stages = await page.locator(".drawer .ckp").innerText();
    if (!stages.includes("未確認") || !stages.includes("照合できません") || /マージ可|マージ前に確認|本番の Remote Config/.test(stages))
      throw new Error("段階を開くと未確認の変更をマージ可能とみなしている");
    await open("empty");
    await check("empty", ".board-empty");
  }
  if (group === "details") {
    await checkApprovalReturn({page, open, check, ticket, button});
    await open("repeat-edit");
    await ticket(12);
    await check("repeat-edit", ".previous-decision summary");
    if (await page.locator(".previous-decision details").getAttribute("open") !== null ||
        await page.locator(".appr-plan").textContent() !== "実行役返本と返品を分け、どちらも入荷数から外します。")
      throw new Error("再申請で今回の説明より過去の長文が前に出ている");
    await click(".previous-decision summary");
    await check("repeat-compare", ".previous-decision blockquote");
    const comparison = await page.locator(".previous-decision blockquote").allTextContents();
    if (!comparison[0]?.endsWith("出版社名も残してください。") || comparison[1] !== "返品分を引いた在庫数に直します。")
      throw new Error("却下時の指示と実行役の申告に欠落または混同");
    await open("repeat-write");
    await ticket(12);
    await check("repeat-write", ".previous-decision summary");
    if (!(await page.locator(".previous-decision").innerText()).includes("アクセスを許可") ||
        !(await page.locator(".appr-operation").innerText()).includes("今回は書き込み") ||
        await page.locator(".appr-read,.appr-prior").count()) throw new Error("前回の許可と今回の書き込みの混同");
    await open("write-file");
    await ticket(12);
    await check("write-file", ".appr-plan");
    if (!(await page.locator(".appr-plan").textContent()).endsWith("集計表に書き込みます。") ||
        await page.locator(".appr-read,.appr-scope-note,.read-toggle").count()) throw new Error("書き込みの理由が不正");
    await open("read-flow");
    await ticket(12);
    await click(".appr-read input");
    await button("再読み込みも許可");
    await check("read-active", ".read-toggle");
    await click(".read-toggle");
    await check("read-first", ".read-grant");
    if (!(await page.locator(".read-grant").innerText()).includes("自動許可 0回")) throw new Error("初回の許可が自動許可に加算された");
    await page.evaluate(() => window.dispatchEvent(new Event("reread-file")));
    await page.getByText("自動許可 1回", { exact:true }).waitFor();
    if (await page.locator(".drawer .appr").count()) throw new Error("許可済みの再読で再確認");
    await page.evaluate(() => window.dispatchEvent(new Event("edit-file")));
    await page.locator(".drawer .appr-actions .btn-primary:enabled").waitFor();
    if (!(await page.locator(".read-grants").evaluate(n => n === document.activeElement))) throw new Error("新規申請が解除欄のフォーカスを奪った");
    await page.keyboard.press("Escape");
    if (!(await page.locator(".read-toggle").evaluate(n => n === document.activeElement))) throw new Error("解除欄からの復帰先が不明");
    if (!(await page.locator(".appr-scope-note").innerText()).includes("再読み込み")) throw new Error("再確認の理由がない");
    if (await page.locator(".appr-plan").textContent() !== "実行役返品分を引いた在庫数に直します。") {
      throw new Error("今回の編集理由と申告者がわからない");
    }
    await check("read-edit", ".appr-operation");
    if (!(await page.locator(".appr-operation").innerText()).includes("編集") || await page.locator(".appr-read").count()) {
      throw new Error("同じパスの編集を読み取りと混同");
    }
    const note = page.locator(".appr-reason");
    await checkComposition(page, note, check);
    await note.fill("在庫表は変更せず、差を報告してください");
    await click(".read-toggle");
    await check("read-while-editing", ".read-grant");
    await click(".read-grant button");
    if (await page.locator(".read-toggle").count() || await note.inputValue() !== "在庫表は変更せず、差を報告してください") {
      throw new Error("解除した許可が残るか下書きが消えた");
    }
    await button("却下して送信");
    await page.evaluate(() => window.dispatchEvent(new Event("reread-file")));
    await page.locator(".drawer .appr-actions .btn-primary:enabled").waitFor();
    await check("read-again", ".appr-read input");
    if (await page.locator(".appr-plan,.appr-prior").count()) throw new Error("前の編集理由を読み取りに流用");
    if (await page.locator(".previous-decision > blockquote").innerText() !== "在庫表は変更せず、差を報告してください" ||
        await page.locator(".previous-decision > span").innerText() !== "前回は編集のためのアクセスを却下" ||
        await page.locator(".appr-operation strong").innerText() !== "今回は読み取り" ||
        await note.inputValue()) throw new Error("再申請の範囲と却下時の指示が混在");
    if (await page.locator(".appr-read input").isChecked()) throw new Error("許可解除後の対象が選択済み");
    // 閉じた申告を本人の指示と誤認せず、指示自体が読めないときは失敗させる。
    const priorFeedback = page.locator(".previous-decision > blockquote");
    await priorFeedback.evaluate(node => { node.hidden = true; });
    const missing = await checkPriority(page, "read-again");
    await priorFeedback.evaluate(node => { node.hidden = false; });
    if (!missing.includes("初期表示で欠け .previous-decision > blockquote"))
      throw new Error("本人の指示が隠れたまま承認できる");
    const oldPlan = page.locator(".previous-decision details blockquote");
    if (await oldPlan.isVisible()) throw new Error("前の申告を展開する前から表示");
    await click(".previous-decision summary");
    if (await oldPlan.innerText() !== "返品分を引いた在庫数に直します。" || !await oldPlan.isVisible() ||
        await priorFeedback.innerText() !== "在庫表は変更せず、差を報告してください")
      throw new Error("前の申告を開いたときに本人の指示が混ざる");
    await open("read-manage");
    await ticket(13);
    await click(".read-toggle");
    await check("read-manage", ".read-grant");
    const files = await page.locator(".read-grant strong").allTextContents();
    if (files[0] !== "仕入れ\\在庫.csv" || files[1] !== "オンライン注文\\在庫.csv") throw new Error("同名ファイルの見出しを区別できない");
    const remove = await page.locator(".read-grant button").first().boundingBox();
    const removeCenter = [remove.x + remove.width / 2, remove.y + remove.height / 2];
    await page.mouse.click(...removeCenter);
    await page.waitForTimeout(100);
    if (await page.locator(".read-grant button").first().isEnabled()) throw new Error("位置が変わった直後も解除できる");
    await page.mouse.click(...removeCenter);
    if (await page.locator(".read-grant").count() !== 1 || !(await page.locator(".read-grant").innerText()).includes("オンライン注文")) {
      throw new Error("別の場所の同名ファイルも解除された");
    }
    await click(".read-grant button");
    if (!await page.locator(".drawer-title").evaluate(n => n === document.activeElement)) throw new Error("解除後の見出しに戻れない");
    await open("read-failure");
    await ticket(13);
    await click(".read-toggle");
    await click(".read-grant button");
    await check("read-failure", ".read-grant [role=alert]");
    await click(".read-grant button");
    if (await page.locator(".read-grant [role=alert]").count() || await page.locator(".read-grant").count() !== 1) {
      throw new Error("解除に再試行できない");
    }
    await open("approval-standalone");
    await page.locator(".approval-standalone .btn-primary:enabled").waitFor();
    await check("approval-standalone", ".approval-standalone .appr-summary");
    if (await page.locator(".appr-reason").count()) throw new Error("理由を送れない依頼に入力欄がある");
    await click(".approval-standalone .btn-primary");
    await page.locator(".approval-standalone .appr-reason").waitFor();
    if (!await page.locator(".approval-standalone .btn-primary").isDisabled()) throw new Error("次の依頼が即座に許可できる");
    await page.locator(".appr-reason").fill("在庫は先週の集計を参照してください");
    await page.locator(".appr-actions .btn-danger:enabled").waitFor();
    await check("approval-standalone-reply", ".appr-actions .btn-danger");
    await open("approval-opencode");
    await ticket(12);
    await check("approval-opencode", ".appr-location");
    if (!(await page.locator(".appr-location").allTextContents()).join("").includes("D:\\書店\\仕入れ\\*")) {
      throw new Error("ファイル名のパターンを確認できない");
    }
    await open("approval-files");
    await ticket(9);
    await check("decision-switch",".approval-kind");
    if (!(await page.locator(".approval-kind").innerText()).includes("承認待ち 2件") ||
        await page.locator('[data-ticket="9"] .tcard-focus:visible').count())
      throw new Error("別の判断が見えないか、選択中の質問が重複している");
    await page.locator('[data-ticket="35"]').focus();
    await page.keyboard.press("ArrowDown");
    await page.locator('[data-ticket="15"]:focus').waitFor();
    await page.keyboard.press("ArrowUp");
    await page.locator('[data-ticket="35"]:focus').waitFor();
    await open("approval-files");
    await check("approval-list", ".approval-ticket .tcard-sub");
    if (!(await page.locator(".approval-ticket").innerText()).includes("新刊の在庫.csv")) throw new Error("一覧に対象ファイルがない");
    await ticket(12);
    await check("approval-files", ".appr-waiting button");
    const active = page.locator(".drawer .appr-summary");
    if (!await active.evaluate(n => {
      const name = n.querySelector("strong");
      const parent = n.querySelector("span");
      return name && parent && name.getBoundingClientRect().bottom <= parent.getBoundingClientRect().top &&
        parseFloat(getComputedStyle(name).fontSize) >= 20 && parseFloat(getComputedStyle(parent).fontSize) >= 12;
    })) throw new Error("同じフォルダーの中で対象ファイルを先に読めない");
    const reason = page.locator(".drawer .appr-reason");
    const allow = page.locator(".drawer .appr-actions .btn-primary");
    if (await active.textContent() !== "D:\\書店\\仕入れ\\新刊の在庫.csv" ||
        !(await page.locator(".appr-prior").innerText()).includes("許可 2回 · 却下 1回") ||
        await allow.count() !== 1) throw new Error("操作の対象、回数、許可先が不明");
    await click(".appr-waiting button");
    if (!(await active.textContent()).endsWith("新刊の予約.csv") || await page.locator(".appr-read").count() ||
        !(await page.locator(".appr-operation").innerText()).includes("種類未確認")) throw new Error("未確認の操作を読み取り扱い");
    await reason.fill("予約の集計表を使ってください");
    if (await allow.count()) throw new Error("代案の入力中に許可できる");
    await check("approval-draft", ".appr-actions .btn-danger");
    await click(".appr-waiting button");
    if (await reason.inputValue() || await page.locator(".appr-read input").isChecked()) throw new Error("却下理由または再読み込みを別の操作に持ち越した");
    await click(".appr-read input");
    await check("approval-scope", ".appr-read small");
    await allow.click();
    const send = page.locator(".appr-actions .btn-danger");
    await send.waitFor();
    if (!await send.isDisabled() || await reason.inputValue() !== "予約の集計表を使ってください" ||
        !await active.evaluate(n => n === document.activeElement)) throw new Error("操作の交代時に説明や下書きを確認できない");
    await page.locator(".appr-actions .btn-danger:enabled").waitFor();
    await button("却下を取り消す");
    if (await page.locator(".appr-waiting").count() || await allow.count() !== 1) throw new Error("解決した依頼が重複");
    await open("approval-codex");
    await ticket(12);
    await check("approval-codex", ".appr-purpose");
    if (await active.textContent() !== "pnpm test-orders\npnpm test-returns") throw new Error("複数行のコマンドの欠落");
    await open("startup");
    await click(".startup-waits summary");
    await check("startup", ".startup-waits section");
    await open();
    await ticket(9);
    await click(".decision-choice");
    await button("回答して再開");
    await page.locator(".drawer [data-jump=reply]").fill("更新後に注文の互換性を確認してください");
    await button("追加指示を予約");
    await check("queued", ".brief-pending");
    if ((await page.locator(".drawer-body").innerText()).includes("要判断")) throw new Error("回答済みの判定を再要求");
    await button("取り消す");
    await page.locator(".brief-pending").waitFor({state:"detached"});
    await open("pstack-worker");
    await ticket(13);
    await click(".guide-trigger");
    await check("worker-guides", ".pstack-requests input");
    if (await page.locator(".pstack-results").getByText("no-prose").count()) throw new Error("未導入の手順が案内されている");
    await page.locator(".pstack-requests input").fill("判断");
    await page.getByRole("button",{name:/判断の根拠 why/}).click();
    await check("guide-draft", ".drawer textarea[data-jump=reply]:focus");
    const box = page.locator(".drawer textarea[data-jump=reply]");
    if (!(await box.inputValue()).includes("方針を選んだ理由") || (await box.inputValue()).includes("pstack の why") ||
        (await page.locator(".guide-trigger small").innerText()) !== "why" ||
        await box.evaluate(e => e.scrollHeight > e.clientHeight + 1) ||
        await page.locator(".brief-pending").count()) throw new Error("手順の下書きが見切れたか、確認前に送信された");
    await open("pstack-rules");
    await ticket(13);
    await click(".guide-trigger");
    await page.locator(".pstack-requests input").fill("規約");
    await check("pstack-audit", ".pstack-results [data-active=true]");
    await page.getByRole("button",{name:/開発規約の検査方法を聞く no-prose/}).click();
    await check("pstack-audit-draft", ".drawer textarea[data-jump=reply]:focus");
    if (!(await box.inputValue()).includes("型や自動検査") || !((await box.inputValue()).endsWith("変更や外部送信は不要です。")) ||
        await page.locator(".guide-trigger small").innerText() !== "no-prose" || await box.evaluate(e => e.scrollHeight > e.clientHeight + 1) ||
        await page.locator(".brief-pending").count()) throw new Error("開発規約の確認で手順が違う、文が切れる、または本人の送信前に実行される");
    await open("followup");
    await ticket(13);
    const answer = page.locator(".from-worker .reply-to");
    await answer.waitFor();
    await box.fill("除外した4件の内訳は？");
    await answer.click();
    await check("reply-to",".reply-quote");
    if (await page.locator(".reply-quote p").isVisible() ||
        !(await box.evaluate(el => el === document.activeElement))) throw new Error("引用が重複したか、入力欄に移動しなかった");
    await click(".reply-quote summary");
    if (!(await page.locator(".reply-quote").innerText()).includes("出荷済みは38件")) throw new Error("返信先の確認ができない");
    await click(".reply-quote summary");
    await box.press("End");
    await box.pressSequentially(" /wh");
    await check("slash-guide", ".pstack-results [data-active=true]");
    if (await page.locator(".pstack-requests input").count()) throw new Error("手順の検索欄が重複");
    await box.press("Enter");
    await check("reply-guide", ".guide-trigger small");
    if (await box.inputValue() !== "除外した4件の内訳は？" || await page.locator(".guide-trigger small").innerText() !== "why"
      || await page.locator(".brief-pending").count() || !await page.locator(".reply-quote").count()) throw new Error("引用・手順・本文が失われたか自動送信された");
    await box.press("Control+Enter");
    await check("reply-queued",".brief-pending");
    if (await page.locator('.from-worker').filter({hasText:"未読"}).count() ||
        await page.locator('[data-ticket="13"]').filter({hasText:"未読の返答"}).count() ||
        await page.getByRole("button", {name:/返答 .*既読にする/}).count())
      throw new Error("引用した返答の未読が、返信を受け付けた後も残った");
    const preview = await page.locator(".brief-pending").innerText();
    if (preview.includes("38件") || preview.includes("を参照して") || !preview.includes("除外した4件の内訳は？")) throw new Error("質問が引用や制御文に埋もれている");
    await click(".brief-pending .quoted-reply summary");
    const queued = await page.locator(".brief-pending").innerText();
    if (!queued.includes("4件の内訳") || !queued.includes("38件") || !queued.includes("why") ||
        await page.locator(".reply-quote").count() || await box.inputValue() || !await page.locator(".brief-messages .from-worker[data-highlight]").count()) {
      throw new Error("選んだ返答への追加質問が保持されていない");
    }
    await click(".brief-pending .quoted-reply summary");
    await page.locator(".brief-pending").getByRole("button",{name:"編集"}).click();
    await check("reply-edit",".instruction-edit textarea");
    const revision = page.locator(".instruction-edit textarea");
    if (await revision.inputValue() !== "除外した4件の内訳は？" || await box.isVisible() ||
        await page.locator(".brief-pending .instruction-body").count()) throw new Error("編集中に質問や入力欄が重複");
    const apart = await page.locator(".instruction-edit .reply-actions").evaluate(actions => {
      const [cancel, save] = Array.from(actions.children, el => el.getBoundingClientRect());
      return save.left - cancel.right >= 8 && Math.abs(save.right - actions.getBoundingClientRect().right) < 2;
    });
    if (!apart) throw new Error("編集の破棄と更新を押し分けられない");
    await revision.fill("除外した4件を曜日別に教えてください。");
    await button("指示を更新");
    await page.locator(".brief-pending").getByText("除外した4件を曜日別に教えてください。").waitFor();
    await click(".brief-pending .quoted-reply summary");
    const updated = await page.locator(".brief-pending").innerText();
    if (!updated.includes("38件") || !updated.includes("why")) throw new Error("編集後に引用・手順が消えた");
    await open("handover");
    await check("handover", ".attention-list .board-resume");
    if (await page.locator(".bcol-done [data-ticket]").count() !== 3 ||
        !await page.locator('[data-ticket="13"]').innerText().then(t => t.includes("自動実行オフ") && t.includes("予約なし"))) {
      throw new Error("手動再開の理由か直近の成果が読めない");
    }
    await click(".board-updates summary");
    await check("handover-updates",".update-question");
    if (await page.locator(".update-ticket").count() !== 3 || !await page.locator(".update-question").innerText().then(t => t.includes("利用制限"))) {
      throw new Error("停止中の仕事が完了の変更に埋もれた");
    }
    await click(".board-updates summary");
    await click(".more-closed");
    await check("reports", '[data-ticket="103"] .tcard-focus-text');
    const report = page.locator('[data-ticket="103"]');
    if ((await report.innerText()).includes("照合資料") || !(await report.innerText()).includes("8%")) throw new Error("完了欄で長い報告の要点が読めない");
    await report.click();
    await check("report-lead", ".result-body summary");
    const lead = await page.locator(".drawer-focus-text").innerText();
    if (lead !== "今週の売上は前週比で8%増えました。") throw new Error("結果が文の途中まで、または詳細に埋もれている");
    const leadTop = (await page.locator(".drawer-focus-text").boundingBox()).y;
    await click(".drawer-focus .brief-long summary");
    await check("report-full",".drawer-focus .brief-long[open] summary");
    if (Math.abs((await page.locator(".drawer-focus-text").boundingBox()).y - leadTop) > 1 ||
        (await page.locator(".drawer-focus").innerText()).split(lead).length !== 2)
      throw new Error("報告の続きを開くと冒頭が動くか重複する");
    const bottom = await page.locator(".drawer-focus .brief-long[open] p").evaluate(p => {
      const scroller = p.closest(".drawer-body");
      const text = p.firstChild;
      const end = document.createRange();
      end.setStart(text,text.length - 1);
      end.setEnd(text,text.length);
      p.scrollIntoView({block:"end"});
      const last = end.getBoundingClientRect();
      const frame = scroller.getBoundingClientRect();
      return p.textContent.endsWith("照合資料は週次報告に添付しました。") && last.height > 0 && last.bottom <= frame.bottom && last.top >= frame.top;
    });
    if (!bottom) throw new Error("報告の末尾までスクロールできない");
    await open("returning");
    await check("returning", '[data-ticket="13"] .tcard-sub');
    const single = async id => {
      if (await page.locator(`[data-ticket="${id}"]`).count() !== 1) throw new Error("仕事の重複または欠落 #" + id);
    };
    await single(13);
    await single(15);
    const queue = await page.locator(".attention-list [data-ticket]").evaluateAll(nodes => nodes.map(e => e.dataset.ticket).join(","));
    if (queue !== "12,15,9,35" || !await page.locator('.attention-list [data-ticket="15"] .tcard-focus').getByText("未送信 1件").count())
      throw new Error("承認、指示の送信、質問の順になっていない " + queue);
    if (await page.locator(".bcol-expand").count()) await click(".bcol-expand");
    await page.locator('.bcol-done [data-ticket]').first().waitFor();
    await checkColumns(page, ["要対応","新着","実行中","ブロック","完了"]);
    await ticket(15);
    await button("未送信の文を使う");
    await check("recover-draft", ".drawer textarea[data-jump=reply]:focus");
    if (await page.locator(".delivery-issues").innerText().then(t => t.includes("新しい条件")))
      throw new Error("復元した本文が入力欄の外にも表示されている");
    await click(".original-instruction summary");
    if (!(await page.locator(".delivery-issues").innerText()).includes("新しい条件"))
      throw new Error("復元後に元の指示と比較できない");
    if (!(await page.locator(".drawer textarea[data-jump=reply]").inputValue()).includes("新しい条件で見積もってください"))
      throw new Error("未送信の指示を編集できない");
    await box.fill("新しい条件で見積もってください。必要なら送料も含めてください。");
    await button("指示して再開");
    await page.locator(".drawer-running .drawer-focus-text").waitFor();
    await page.waitForFunction(() => {
      const top = document.querySelector(".board").getBoundingClientRect().top;
      const head = document.querySelector(".attention-list .bcol-head");
      const count = head?.querySelector(".bcol-count").textContent;
      const jump = document.querySelector(".board-return");
      return count === "3" && (head.getBoundingClientRect().top < top - 1 ?
        jump?.textContent.includes("要対応 3件") : !jump);
    });
    await check("recovered-message",".drawer-running .drawer-focus-text");
    if (await page.locator(".delivery-issues").count() || await page.getByRole("button",{name:"未送信の文を使う"}).count())
      throw new Error("送信済みの下書きをもう一度復元できる");
    if (await page.locator(".brief-messages .from-user").filter({hasText:"送料も含めて"}).count() !== 1)
      throw new Error("編集して送った指示が1件だけ表示されていない");
    await page.keyboard.press("Escape");
    await page.locator('.bcol-running [data-ticket="15"]:focus').waitFor();
    await page.locator(".board-return").waitFor({state:"detached"});
    await check("recovered-list",'.bcol-running [data-ticket="15"]');
    if (await page.locator('.attention-list [data-ticket="15"]').count() ||
        (await page.locator('[data-ticket="15"]').innerText()).includes("未送信")) throw new Error("送信後も要対応に残る");
    const remaining = () => page.locator(".attention-list [data-ticket]").evaluateAll(nodes => nodes.map(e => e.dataset.ticket).join(","));
    if (await remaining() !== "12,9,35") throw new Error("再開した結果を確認すると他の要対応が消える");
    // 詳細で新着のチケットを読んだまま、要対応列だけのスクロールから先頭に戻れる。
    await ticket(16);
    const selected = page.locator('.drawer[aria-label^="#16 "]');
    await selected.waitFor();
    const attention = page.locator(".attention-list .bcol-body");
    await attention.evaluate(col => {
      col.style.maxHeight = "140px";
      col.scrollTop = col.scrollHeight;
    });
    await page.waitForFunction(() => document.querySelector(".attention-list [data-ticket]").getBoundingClientRect().bottom
      <= document.querySelector(".attention-list .bcol-body").getBoundingClientRect().top);
    await check("attention-away",".board-return");
    await button("要対応 3件の先頭へ戻る");
    await page.locator(".board-return").waitFor({state:"detached"});
    if (await attention.evaluate(col => col.scrollTop)) throw new Error("要対応の先頭に戻れない");
    await attention.evaluate(col => col.style.removeProperty("max-height"));
    await check("attention-back",".attention-list .bcol-head:focus");
    if (await remaining() !== "12,9,35" || !await selected.isVisible() ||
        await page.locator(".drawer").count() !== 1 || !await page.locator('.bcol-todo [data-ticket="16"][aria-current=true]').count())
      throw new Error("別の仕事や承認が開いたか、戻ったときに要対応が消えた");
    await page.keyboard.press("Tab");
    await page.locator('.attention-list [data-ticket="12"]:focus').waitFor();
    await open("returning");
    await click(".board-updates summary");
    await check("update-list",".update-row .delivery-count");
    for (const id of [13,15,8]) await single(id);
    const order = await page.locator(".update-ticket").evaluateAll(nodes => nodes.map(e => e.dataset.ticket).join(","));
    if (order !== "15,13,8") throw new Error("未送信・返答・完了の順に表示されない " + order);
    await ticket(15);
    await check("undelivered",".delivery-issues article");
    await button("詳細を閉じる");
    await page.locator('.update-ticket[data-ticket="15"]:focus').waitFor();
    await page.keyboard.press("ArrowDown");
    await page.locator('.update-ticket[data-ticket="13"]:focus').waitFor();
    await page.keyboard.press("Enter");
    await check("reply-read", ".brief-messages .from-worker");
    await single(13);
    const conversation = page.locator(".brief-messages");
    for (const phrase of ["予約を除くと出荷は何件ですか？", "出荷済みは38件です。予約の4件は集計から外しました。"]) {
      if (await conversation.getByText(phrase,{exact:true}).count() !== 1) throw new Error("指示と返答の組が不正");
    }
    await button("返答 1件を既読にする");
    await page.locator(".drawer-title:focus").waitFor();
    await check("reply-seen",".brief-messages .from-worker");
    if (await page.locator('.update-ticket[data-ticket="13"]').count() || await conversation.getByText("実行役 · 未読").count()) throw new Error("既読の仕事が未読のまま");
    await single(15);
    await button("詳細を閉じる");
    await page.locator(".board-updates summary:focus").waitFor();
    await page.keyboard.press("Enter");
    await page.locator(".attention-list").waitFor();
    await single(13);
    await open("updates");
    await check("updates", '[data-ticket="13"] .tcard-sub');
    await single(13);
    if (await page.locator(".update-shortcut, .board-updates").count()) throw new Error("同じ仕事への入口が複数ある");
    await ticket(13);
    if (await page.locator(".update-list").count()) throw new Error("返答1件に中間画面がある");
    await check("missing-reply", ".drawer [role=alert]");
    await click(".status-history summary");
    await check("history", ".status-history li");
    await open();
    const chat = page.getByRole("button", {name:"アシスタント",exact:true});
    if (await chat.getAttribute("aria-expanded") === "false") await chat.click();
    await check("assistant", ".composer textarea");
    await chat.click();
    for (const [id, name] of [[15,"blocked"],[16,"todo"],[17,"own"]]) {
      await ticket(id);
      await check(name,".drawer-title");
      await button("詳細を閉じる");
    }
    await click(".bcol-expand");
    await ticket(8);
    await check("done",".drawer-title");
    await button("詳細を閉じる");
    await ticket(13);
    await click(".drawer-more summary");
    await check("properties",".drawer-props");
    const unsent = page.locator(".drawer textarea[data-jump=reply]");
    await unsent.fill("出荷日ごとに確認してください");
    const plan = ".drawer-plan-head button";
    const backToTicket = async () => {
      await page.locator(plan + ":focus").waitFor();
      if (await unsent.inputValue() !== "出荷日ごとに確認してください" || await page.locator(".drawer-planning").count()) {
        throw new Error("段階編集から仕事に戻れないか、下書きが失われた");
      }
    };
    await click(plan);
    await check("plan",".drawer-planning .prc-head h2:focus");
    if (await unsent.isVisible() || await page.locator(".drawer .drawer-props:visible").count()) throw new Error("段階編集中に仕事の詳細が混在");
    await page.keyboard.press("Escape");
    await backToTicket();
    await click(plan);
    await click(".drawer-planning .prc-actions .btn-ghost");
    await backToTicket();
    await click(plan);
    await page.locator(".drawer-planning .phr-from-library").selectOption("implementation");
    await check("plan-stage",".drawer-planning .phr-tabs [aria-selected=true]");
    await click(".drawer-planning .prc-actions .btn-primary");
    await backToTicket();
    await page.emulateMedia({reducedMotion:"no-preference"});
    await open("throttled");
    const direct = page.locator(".board-resume");
    await check("manual-resume",".board-resume");
    await page.evaluate(() => {
      window.directSteps = [];
      document.addEventListener("focusin", ({target}) => {
        if (target.matches('.bcol-running [data-ticket="13"]')) queueMicrotask(() => {
          window.resumeMotion = target.getAnimations().some(a => a.id === "resume-from-list");
        });
      });
      for (const kind of ["click","input"]) document.addEventListener(kind,()=>window.directSteps.push(kind), true);
    });
    await direct.click();
    await page.locator('.bcol-running [data-ticket="13"]:focus').waitFor();
    if (await page.locator(".drawer,.board-resume").count() || await page.evaluate(() => window.directSteps.join()) !== "click")
      throw new Error("再開に入力や別画面が必要");
    if (!await page.evaluate(() => window.resumeMotion) ||
        !await page.locator('.bcol-running [data-ticket="13"]').innerText().then(t=>t.includes("作業を再開しました")))
      throw new Error("再開したことや行の移動先が分からない");
    await check("direct-resumed",'.bcol-running [data-ticket="13"]');
    await page.emulateMedia({reducedMotion:"reduce"});
    await open("handover");
    await direct.click();
    const moved = page.locator('.bcol-running [data-ticket="13"]:focus');
    await moved.waitFor();
    if (await moved.evaluate(el => el.getAnimations().some(a => a.id === "resume-from-list")))
      throw new Error("動きを減らす設定でも再開時のアニメーションが動いた");
    await page.emulateMedia({reducedMotion:"no-preference"});
    await open("reply-stop");
    await ticket(13);
    await click(".reply-to");
    await page.locator('.reply-to[aria-pressed="true"]').waitFor();
    await page.evaluate(() => window.dispatchEvent(new Event("stop-worker")));
    await button("続きから再開");
    await page.locator(".drawer-focus-text").filter({hasText:"作業を再開しました"}).waitFor();
    await page.keyboard.press("Escape");
    await page.locator('.bcol-running [data-ticket="13"]').waitFor();
    await open();
    await ticket(17);
    await click(".drawer-finish");
    const completed = page.locator('.bcol-done [data-ticket="17"][aria-current=true]');
    await completed.waitFor();
    if (!await completed.evaluate(el => el.getAnimations().some(a => a.id === "ticket-moved")))
      throw new Error("完了した行の移動先が示されない");
    await page.locator(".drawer-title:focus").waitFor();
    await checkQuietReturn(page, 17);
    await check("completed-return", '.bcol-done [data-ticket="17"]:focus');
    if (await page.locator(".board").evaluate(board => {
      const y = board.getBoundingClientRect().top;
      return [...board.querySelectorAll(".bcol-head, [data-ticket]")].some(el => {
        const r = el.getBoundingClientRect();
        return r.top < y - 1 && r.bottom > y + 1;
      });
    })) throw new Error("完了後の一覧で先頭行が欠けている");
    if (await page.locator('.bcol-done [data-ticket="17"] .pill-warn').count()) throw new Error("完了後も期限の警告が残っている");
    await page.emulateMedia({reducedMotion:"reduce"});
    await open();
    await ticket(17);
    await click(".drawer-finish");
    await completed.waitFor();
    if (await completed.evaluate(el => el.getAnimations().some(a => a.id === "ticket-moved")))
      throw new Error("動きを減らしても完了後の移動を演出している");
    await page.emulateMedia({reducedMotion:"no-preference"});
    await open("lost-feedback");
    await single(13);
    await ticket(13);
    await check("lost-feedback",".delivery-issues strong");
    if (!(await page.locator(".delivery-issues").innerText()).includes("却下済み · 理由は未送信") ||
        await page.getByText("未送信の文を使う").count()) throw new Error("却下理由を再送できるか、却下の成否が不明");
    await button("確認済みにする");
    await page.locator(".delivery-issues").waitFor({state:"detached"});
    await page.keyboard.press("Escape");
    await page.locator('.bcol-running [data-ticket="13"]:focus').waitFor();
    await single(13);
    await open("finding");
    if (await page.locator(".attention-list [data-ticket]").count())
      throw new Error("仮説を見送っただけで本人の判断を要求");
    await ticket(13);
    await check("finding-discarded",".finding-name");
    if (!(await page.locator(".brief-facts").innerText()).includes("見送り") || await page.locator(".finding-origin").count())
      throw new Error("見送った候補を改善対象として表示");
    await box.fill("銀行振込についても確認してください。");
    await page.evaluate(() => window.dispatchEvent(new Event("candidate-chosen")));
    await page.locator(".finding-name").filter({hasText:"返金予定日"}).waitFor();
    await check("finding-selected",".finding-name");
    const facts = await page.locator(".brief-facts").innerText();
    if (facts.includes("受付日") || facts.split("メールにしか").length !== 2 || await page.locator(".finding-origin").count() ||
        !await box.evaluate(el => el === document.activeElement && el.value.includes("銀行振込")))
      throw new Error("改善対象の切り替えで古い案、重複した理由、入力中断のいずれかが発生");
    await open("finding-question");
    await check("finding-board",".attention-list .tcard-focus-text");
    if (!(await page.locator(".attention-list .tcard-sub").innerText()).includes("返金予定日"))
      throw new Error("誰の判断が必要な改善案か一覧から分からない");
    await ticket(13);
    await check("finding-question",".drawer-focus-text");
    if (await page.locator(".finding-origin p").isVisible() || !(await page.locator(".brief-facts").innerText()).includes("正確な日付"))
      throw new Error("今回の判断材料と選定の理由が混ざっている");
    await click(".finding-origin summary");
    await check("finding-context",".finding-origin p");
    if (!(await page.locator(".finding-origin p").innerText()).includes("メールにしか")) throw new Error("採用時の根拠が失われた");
    await open("finished-draft");
    await ticket(13);
    const written = "予約分の入荷日を教えてください。";
    await box.fill(written);
    const closeTask = page.getByRole("button", {name:"詳細を閉じる"});
    // 開いたときの横移動が終わってから、作業完了による位置の変化だけを測る。
    await page.locator(".drawer").evaluate(panel => Promise.all(
      panel.getAnimations().filter(a => a.animationName === "enter-panel").map(a => a.finished.then(() => null))
    ));
    const beforeDone = await closeTask.boundingBox();
    await page.evaluate(() => window.dispatchEvent(new Event("report-arrived")));
    await check("finished-draft",".finished-draft .btn-primary");
    const afterDone = await closeTask.boundingBox();
    if (Math.abs(afterDone.x - beforeDone.x) > 1 || Math.abs(afterDone.y - beforeDone.y) > 1)
      throw new Error("作業が完了したときに詳細を閉じるボタンが移動した " + JSON.stringify({beforeDone, afterDone}));
    if ((await page.locator(".finished-draft p").innerText()) !== written || await box.count() ||
        !(await page.locator(".drawer-focus-text").innerText()).includes("出荷済みは38件"))
      throw new Error("作業が完了したときに書きかけの文か結果が消えた");
    await button("アシスタントの相談欄に移す");
    await check("draft-to-consult",".composer textarea:focus");
    if ((await page.locator(".composer textarea").inputValue()) !== written ||
        !(await page.locator(".composer-target").innerText()).includes("#13")) throw new Error("相談先か本文の取り違え");
    await open("quiet-worker");
    await ticket(13);
    await check("quiet-worker",".brief-event[role=status] time");
    const lastActivity = await page.locator(".brief-event[role=status] time").getAttribute("datetime");
    await button("進捗を聞く");
    const draft = page.locator(".drawer textarea[data-jump=reply]:focus");
    if (!(await draft.inputValue()).includes("報告") || await page.locator(".brief-pending").count())
      throw new Error("送信前に問い合わせを確認できない");
    await button("追加指示を送る");
    await check("quiet-sent", ".brief-pending");
    if (!lastActivity || lastActivity !== await page.locator(".brief-event[role=status] time").getAttribute("datetime") ||
        await page.getByRole("button",{name:"進捗を聞く"}).count())
      throw new Error("問い合わせを実行役の活動として扱ったか、同じ問い合わせが再び出た");
    await button("ミニ表示にする");
    await page.locator('.mini-quiet-count').filter({hasText:"送信待ち 1件"}).waitFor();
    await page.locator('.mini-open-ticket[data-ticket="13"]').press("Enter");
    await page.locator('.drawer[aria-label^="#13 "] .brief-pending').waitFor();
    if (await page.getByRole("button",{name:"進捗を聞く"}).count() || await page.locator(".brief-pending").count() !== 1)
      throw new Error("小窓から進捗を確認すると同じ問い合わせが重複する");
    // 別の仕事を入力中に離席。マスコットなら元の画面、通知ならその仕事を直接開く。
    await open("switch-returning");
    await ticket(9);
    const response = page.locator(".drawer textarea[data-jump=reply]");
    const message = "小さな更新だけ進めてください。";
    await response.fill(message);
    await button("ミニ表示にする");
    await click(".mini-mark");
    await page.locator('.drawer[aria-label^="#9 "]').waitFor();
    if (await response.inputValue() !== message) throw new Error("小窓から戻ると下書きが消えた");
    await button("ミニ表示にする");
    const notice = page.locator(".mini-open-ticket");
    if (await notice.getAttribute("data-ticket") !== "15") throw new Error("小窓に未送信の仕事がない");
    await notice.press("Enter");
    await page.locator('.drawer[aria-label^="#15 "] .drawer-title:focus').waitFor();
    await check("from-mini", ".delivery-issues strong");
    const issue = await page.locator(".delivery-issues .btn-primary").boundingBox();
    const context = await page.locator(".drawer .drawer-focus-text").boundingBox();
    if (!issue || !context || issue.y + issue.height > context.y)
      throw new Error("未送信の通知から開くときは、停止理由より先に文面と復元操作を示す");
    if (!await page.locator('[data-ticket="15"][aria-current=true]').count() || await response.inputValue())
      throw new Error("別の仕事が選択されたか、指示が混ざった");
    await ticket(9);
    if (await response.inputValue() !== message) throw new Error("通知を開くと別件の下書きが消えた");
    await button("詳細を閉じる");
    await button("PR");
    await button("ミニ表示にする");
    await notice.click();
    await page.locator('.full-main[data-view=board] .drawer[aria-label^="#15 "]').waitFor();
    await page.keyboard.press("Escape");
    await page.locator('[data-ticket="15"]:focus').waitFor();

    await open("limit-reopened");
    const savedReset = await page.evaluate(() => document.body.dataset.reset);
    await check("limit-reopened-board", '.attention-list [data-ticket="13"] .tcard-sub');
    if (!savedReset || !(await page.locator('.attention-list [data-ticket="13"] .tcard-sub').innerText()).includes(savedReset) ||
        await page.locator(".board-resume,.resume-together").count()) throw new Error("再起動後の個別時刻を確認できない");
    await ticket(13);
    await check("limit-reopened", ".schedule-resume.btn-primary");
    if (!(await page.locator(".schedule-resume").innerText()).includes(savedReset) ||
        /15分後/.test(await page.locator(".drawer").innerText())) throw new Error("保存した更新より前に予約を提案");
    await click(".schedule-resume");
    await check("limit-rebooked", ".resume-reservation button");
    if (!(await page.locator(".drawer-focus-text").innerText()).includes(savedReset)) throw new Error("承諾した時刻と再開予約が違う");
    await open("limit-reopened-unknown");
    const stoppedCard = '.attention-list [data-ticket="13"]';
    await check("limit-reopened-unknown-board", stoppedCard + " .tcard-sub");
    if (await page.locator(stoppedCard + " .tcard-sub").innerText() !== "利用枠の更新時刻は未定 · 予約なし" ||
        await page.locator(".board-resume,.resume-together").count())
      throw new Error("停止時に未定だった更新時刻か未予約の表示が消えた");
    await ticket(13);
    await check("limit-reopened-unknown", ".pause-reason");
    const inventedReservation = async () => await page.locator(".schedule-resume,.resume-reservation").count() > 0 ||
      /15分後|以降に再開/.test(await page.locator(".drawer").innerText());
    if (await inventedReservation() || !(await page.locator(".pause-reason").innerText()).includes("更新時刻が不明") ||
        !await page.getByRole("button", {name:"続きから再開",exact:true}).isEnabled())
      throw new Error("再起動後の時刻未定で予約を提案したか、理由と手動再開がない");
    // 見た目やクラス名を変えても、根拠のない時刻を併記すれば検出する。
    await page.locator(".pause-reason").evaluate(el => el.append("15分後に再開"));
    if (!await inventedReservation()) throw new Error("時刻未定と矛盾する15分後の提案を見逃した");
    await page.locator(".pause-reason").evaluate(el => el.lastChild.remove());
    await page.keyboard.press("Escape");
    await page.locator(stoppedCard + ":focus").waitFor();
    await open("switch-limit-reset");
    const offer = page.locator('[data-ticket="13"] .tcard-answer');
    await check("limit-board", '.attention-list [data-ticket="13"] .tcard-sub');
    if (!/再開方法を選ぶ/.test(await offer.innerText()) || await page.locator(".board-resume").count())
      throw new Error("更新時刻を確認する前に実行される");
    await button("ミニ表示にする");
    await notice.click();
    await check("limit-reset", ".schedule-resume.btn-primary");
    const timing = await page.locator(".schedule-resume").innerText();
    if (!/\d+\/\d+ 00:25 以降に再開/.test(timing) || /15分後/.test(await page.locator(".drawer").innerText()))
      throw new Error("利用枠の更新を待たずに再開してしまう");
    await click(".schedule-resume");
    await check("limit-scheduled", ".resume-reservation button");
    if (!/00:25 以降に1回だけ再開/.test(await page.locator(".drawer-focus-text").innerText()) ||
        !/01:25/.test(await page.locator(".resume-reservation").innerText()))
      throw new Error("更新に合わせた予約の開始と終了が不明");
    await button("詳細を閉じる");
    await button("ミニ表示にする");
    await notice.filter({hasText:"00:25"}).click();
    await page.locator('.drawer .resume-reservation button').waitFor();
    await button("予約を取り消す");
    await page.locator(".schedule-resume.btn-primary").waitFor();
    await open("limit-unknown");
    await ticket(13);
    await check("limit-unknown",".pause-reason");
    if (await page.locator(".schedule-resume").count() ||
        !(await page.locator(".pause-reason").innerText()).includes("更新時刻が不明"))
      throw new Error("利用枠の時刻を推測して予約を提示");
    for (const [scenario, reason] of [["reserve-wait", "同時実行の空き待ち"], ["reserve-workspace","専用の作業場所の復旧待ち"], ["reserve-late", "利用枠の更新前に予約が切れます"]]) {
      await open(scenario);
      await page.locator('[data-ticket="13"]').filter({hasText:reason}).first().waitFor();
      if (scenario === "reserve-late") {
        await check("reserve-attention",'.attention-list [data-ticket="13"]');
        await click(".board-updates > summary");
        await check("reserve-late-updates",'.update-ticket[data-ticket="13"]');
        const update = await page.locator('.update-ticket[data-ticket="13"]').innerText();
        if (!update.includes(reason) || !/予約期限 .* · 利用枠の更新予定 /.test(update) ||
            /予約なし|予約されていません|予約はありません/.test(update))
          throw new Error("予約の期限と更新予定が分からないか、停止当時の予約なしと矛盾");
        await click(".board-updates > summary");
      }
      await ticket(13);
      if (scenario === "reserve-workspace") {
        const location = await page.locator(".workspace-wait").innerText();
        if (!location.includes("D:/books/worktrees/ticket-13") || !location.includes("belph/ticket-13") ||
            !location.includes("1回だけ再開") || await page.locator(".schedule-resume,.resume-form,.workspace-problem").count())
          throw new Error("作業場所の復旧を待つ間に再度の操作を要求したか、場所が違う");
      }
      await check(scenario, scenario === "reserve-late" ? ".resume-reservation .btn-primary" : ".resume-reservation button");
      if (!(await page.locator(".drawer-focus-text").innerText()).includes(reason) ||
          !(await page.locator(".resume-reservation").innerText()).includes(scenario === "reserve-late" ? "予約期限" : "予約終了"))
        throw new Error("予約時刻を過ぎた後の停止理由か終了時刻が分からない");
      if (scenario === "reserve-late") {
        const change = page.locator(".resume-reservation .btn-primary");
        const time = (await change.innerText()).split(" 以降に変更")[0];
        if (!/\d\d:\d\d/.test(time)) throw new Error("変更後の時刻が不明");
        await change.click();
        await check("reserve-moved", ".resume-reservation button:only-of-type");
        if (!(await page.locator(".drawer-focus-text").innerText()).includes(time + " 以降に1回だけ再開") ||
            await page.locator(".drawer textarea:visible, .resume-reservation .btn-primary").count())
          throw new Error("変更時刻のずれ、重複操作または再回答の要求");
      }
      await button("予約を取り消す");
      if (scenario === "reserve-workspace") {
        await check("workspace-cancelled", ".workspace-problem button");
        if (await page.locator(".resume-form,.pause-reason,.workspace-wait,.resume-reservation").count())
          throw new Error("再開できない作業場所のまま再開操作を提示");
        await page.evaluate(() => window.dispatchEvent(new Event("restore-workspace")));
        await button("作業場所を再確認");
      }
      await page.locator(".resume-form").waitFor();
      if ((await page.locator(".drawer").innerText()).includes(reason)) throw new Error("取消後に古い待ち理由が残った");
    }
    await open("after-close");
    if (await page.locator(".board-resume").count()) throw new Error("中断理由を見る前に即時再開");
    await ticket(13);
    await check("after-close",".drawer-focus-text");
    if (await page.locator(".schedule-resume,.decision-choice").count() ||
        !/自動では再開しません/.test(await page.locator(".pause-reason").innerText()))
      throw new Error("1回限りの再開を繰り返すか、停止を本人への質問として表示");
    await button("続きから再開");
    await page.locator(".drawer-running .drawer-focus-text").filter({hasText:"作業を再開しました"}).waitFor();
    await open("reserve");
    if (await page.locator(".board-resume").count()) throw new Error("未確認の回答や予約を見ないまま再開できる");
    await page.evaluate(() => {
      window.steps = [];
      document.addEventListener("click", () => window.steps.push("click"), true);
    });
    await ticket(13);
    await check("reserve", ".decision-record");
    if (await page.locator(".decision-match").innerText() !== "出荷済みの注文")
      throw new Error("回答番号だけでは当時の集計対象を読めない");
    const drawer = page.locator(".drawer-body");
    const stopped = await drawer.innerText();
    if (/429|実行役が受信/.test(stopped) || stopped.split("2番でお願いします。").length !== 2 || !stopped.includes("回答後の報告なし"))
      throw new Error("保存済みの回答と実行役の受信を混同、または重複");
    await page.getByRole("button", {name:"今すぐ再開",exact:true}).waitFor();
    await button("15分後に再開");
    await page.locator(".resume-reservation").waitFor();
    await check("reserved",".resume-reservation button");
    const scheduled = await page.locator(".drawer-focus-text").innerText();
    if (!/\d\d:\d\d 以降に1回だけ再開/.test(scheduled) ||
        await page.locator(".attention-list,.board-resume,.resume-form,.retry-condition").count() ||
        !(await page.locator('[data-ticket="13"]').innerText()).includes(scheduled) ||
        !await page.locator(".drawer-title:focus").count()) throw new Error("予約中の要対応・焦点・一覧時刻が不整合");
    await button("予約を取り消す");
    await page.locator(".schedule-resume").waitFor();
    if (await page.evaluate(() => window.steps.length) !== 3 || !await page.locator(".drawer-title:focus").count() ||
        !(await drawer.innerText()).includes("自動実行はオフのまま")) throw new Error("予約と取消の手数・焦点・自動実行の状態が不正");
    await click(".decision-record summary");
    await check("reserve-context",".decision-record li");
    if (!/出荷済みの注文/.test(await page.locator(".decision-record li").nth(1).innerText()) ||
        await page.locator(".decision-match").count() || await page.locator(".decision-record li[data-selected] b").innerText() !== "出荷済みの注文")
      throw new Error("当時の選択肢の順序が失われた");
    await page.locator(".resume-form textarea").fill("予約分を別にまとめてください。");
    if (await page.locator(".schedule-resume").count()) throw new Error("書きかけの指示があるのに予約できる");
    await page.locator(".resume-form textarea").fill("");
    // 取消した予約と再予約の間に分が変わる。2回目のクリックから15分後を照合する。
    const nextTime = await page.evaluate(() => {
      const clickedAt = Date.now() + 90_000;
      const next = new Date(clickedAt + 15 * 60_000);
      Date.now = () => clickedAt;
      return [next.getHours(), next.getMinutes()].map(n => String(n).padStart(2, "0")).join(":");
    });
    await button("15分後に再開");
    await page.locator(".resume-reservation").waitFor();
    const rebooked = await page.locator(".drawer-focus-text").innerText();
    if (rebooked === scheduled || !rebooked.endsWith(nextTime + " 以降に1回だけ再開") ||
        !(await page.locator('[data-ticket="13"]').innerText()).includes(rebooked))
      throw new Error("取消した時刻が残っているか、再予約の時刻が一覧と一致しない");
    await page.keyboard.press("Escape");
    await check("reserved-list",'[data-ticket="13"]:focus .tcard-focus-text');
    if (await page.locator(".attention-list,.board-resume").count() ||
        (await page.locator('.bcol-running:has([data-ticket="13"]) .bcol-title').innerText()) !== "再開予定" ||
        !(await page.locator('[data-ticket="13"]').innerText()).includes(rebooked)) throw new Error("再開予定の一覧に別の時刻や回答操作が出た");
    await open("reserve-expired");
    await ticket(13);
    await check("reserve-expired",".pause-reason[role=status]");
    if (!/予約期限を過ぎた/.test(await drawer.innerText()) || !/未出荷の予約分は翌週/.test(await drawer.innerText()))
      throw new Error("期限切れの理由か履歴取得範囲外の回答が消えた");
    await button("今すぐ再開");
    await page.locator(".drawer-focus-text").filter({hasText:"作業を再開しました"}).waitFor();
    await open("reservation-receipt");
    await ticket(13);
    await check("reservation-receipt",".decision-record");
    if (!/再開を試みましたが、利用制限が続いています/.test(await drawer.innerText())) throw new Error("予約した再開でも停止したことが分からない");
    if (!/実行役が受信/.test(await drawer.innerText()) || !/発送日の内訳/.test(await drawer.innerText()))
      throw new Error("後続指示があると回答の受信確認が消える");
    await open("retry");
    const at = await page.locator('[data-ticket="13"] .tcard-focus-text').innerText();
    if (at.includes("再判定") || !at.includes("以降に自動再試行") ||
        await page.locator(".board-resume,.attention-list").count()) throw new Error("再判定と予約時刻を混同");
    await check("auto-retry",'[data-ticket="13"] .tcard-focus-text');
    await click(".board-updates summary");
    if (!(await page.locator(".update-ticket").innerText()).includes(at)) throw new Error("変更一覧から予約時刻が消えた");
    await ticket(13);
    await check("auto-retry-detail",".drawer-focus-text");
    if (await page.locator(".drawer-focus-text").innerText() !== at || !await page.locator(".retry-condition").innerText().then(t=>t.includes("再判定")) ||
        (await page.locator(".drawer-body").innerText()).includes("429")) throw new Error("予約・停止の根拠が欠けたか、同じエラーが重複");
    await open("retry-off");
    await check("retry-held",'[data-ticket="13"] .tcard-automatic');
    const held = await page.locator('[data-ticket="13"]').innerText();
    if (held.includes("自動再試行") || !held.includes("自動実行オフ") || !held.includes("保留")) throw new Error("停止中に自動再開を約束した");
    await open("throttled");
    if (await chat.getAttribute("aria-expanded") === "false") await chat.click();
    await check("throttled-chat", ".msg-activity");
    if (!(await page.locator(".msg-activity").innerText()).includes("自動再送はしません")) throw new Error("再送の有無が不明");
    await chat.click();
    // 自動化側が省略した操作、意図せず必要になった入力、状態遷移の欠落を記録する。
    await page.evaluate(() => {
      const trace = window.journey = {steps:[], motion:[]};
      document.addEventListener("click", e => trace.steps.push(e.target.closest("[data-ticket]")?.dataset.ticket ??
        e.target.closest("button")?.innerText), true);
      document.addEventListener("input", () => trace.steps.push("input"), true);
      document.addEventListener("animationstart", e => {
        if (e.target.matches(".drawer,.drawer-status,.tcard[aria-current=true] .tcard-title,[data-single] .drawer-title")) trace.motion.push(e.animationName);
      });
    });
    await ticket(13);
    await page.waitForFunction(() => ["enter-panel","locate-ticket","status-change"].every(name => window.journey.motion.includes(name)));
    await check("throttled-worker", ".drawer-focus-text");
    if (!(await page.locator(".drawer-body").innerText()).includes("再試行の予約はありません")) throw new Error("再試行の有無が不明");
    if ((await page.locator('[data-ticket="13"]').innerText()).includes("回答する")) throw new Error("利用制限に回答を要求");
    if (await page.locator(".board-wrap:visible,.board-resume").count()) throw new Error("切替先がないのにタイトルと再開操作が重複");
    await page.evaluate(() => { window.journey.motion = []; });
    await button("続きから再開");
    await page.locator(".drawer-running").waitFor();
    await page.waitForFunction(() => window.journey.motion.includes("status-change"));
    const trace = await page.evaluate(() => window.journey);
    if (trace.steps.join("/") !== "13/続きから再開" || trace.motion.includes("enter-panel") ||
        await page.locator(".drawer-running .drawer-id").innerText() !== "#13") {
      throw new Error("再開時に同じチケットを追えない " + JSON.stringify(trace));
    }
    await page.locator(".drawer .brief-event").filter({hasText:"429"}).waitFor({state:"hidden"});
    await check("resumed", ".drawer-running .drawer-focus-text");
    await page.evaluate(() => {
      document.addEventListener("focusin", ({target}) => {
        if (target.matches('[data-ticket="13"]')) queueMicrotask(() => {
          window.journey.landed = target.getAnimations().some(a => a.id === "return-to-ticket");
        });
      });
    });
    await button("詳細を閉じる");
    await page.locator('[data-ticket="13"]:focus').waitFor();
    if (!await page.evaluate(() => window.journey.landed)) throw new Error("再開後に移動した行の位置を示さなかった");
  }
  if (group === "work") {
    await open();
    await button("開発");
    await check("dev", ".dev-evidence");
    await checkDevelopment(page, "dev");
    await click(".dev-row-main[aria-expanded=false]");
    await check("criteria", ".dev-row-detail");
    await checkDevelopment(page, "criteria");
    await checkDevelopmentEdges(page);
    if (await page.getByRole("button", {name:"操作を確認 #12",exact:true}).count() !== 1 ||
        await page.locator(".dev-cell[aria-expanded=true]").count() !== 1) throw new Error("展開した段階または操作先が不明");
    if (await page.locator(".dev-row-detail .ckp-stage").count() !== 1) throw new Error("別段階の情報が混在");
    await page.locator(".dev-cell:not(:disabled)").first().click();
    await check("other-stage",".ckp-stage .ck-item-title");
    await checkDevelopment(page, "other-stage");
    await button("操作を確認 #12");
    await check("dev-approval", ".drawer .appr-summary");
    if (await page.locator(".dev-row-main[aria-current=true]").count() !== 1 ||
        await page.locator(".dev-steps:visible, .dev-action:visible").count()) throw new Error("承認中に工程と操作が重複");
    await button("詳細を閉じる");
    await click(".dev .prv-toolbar button");
    await check("phases", ".phr-tabs [aria-selected=true]");
    await button("PR");
    await check("pr", ".prv-item-human .prv-fix");
    if (await page.locator(".prv-passed:not([open])").count() !== 1) throw new Error("確認済みの項目が未解決の条件に混在");
    await button("対応方針を相談");
    await check("pr-chat", ".composer-target");
    if (await page.locator(".chat-log").count() || !await page.locator(".composer textarea:focus").count()) {
      throw new Error("チケットの相談に別の会話が混在、または入力欄に移動できない");
    }
    if (await page.getByRole("button", {name:"対応方針を相談",exact:true}).count() ||
        !(await page.locator(".composer-target").innerText()).includes("#35")) throw new Error("相談元が不明または操作が重複");
    await button("アシスタント");
    await button("レビュー #35");
    await check("pr-review", ".review-decision .btn-primary");
    if (await page.locator(".prv-row-main[aria-current=true]").count() !== 1 ||
        await page.locator(".prv-detail:visible, .prv-marks:visible").count()) throw new Error("レビュー中に別の詳細が表示された");
    await button("詳細を閉じる");
    await page.locator(".prv-row-main").nth(1).click();
    await check("pr-human",".prv-detail-title");
    if (await page.locator(".prv-detail .btn-primary").count() !== 1 ||
        await page.locator(".prv-detail-links button").filter({hasText:"api#120"}).count() ||
        !(await page.locator(".prv-item-human .prv-fix").innerText()).includes("notify_segment"))
      throw new Error("マージ前の確認で対象の根拠か PR への一意な入口がない");
    // 架空 PR を外部に開かず、実際に渡した対象と回数を検査する。
    await page.evaluate(() => {
      window.prLinks = [];
      window.open = url => { window.prLinks.push(url); return null; };
    });
    await button("PR を開く");
    if (await page.evaluate(() => window.prLinks.join()) !== "https://github.com/example/api/pull/120" ||
        await page.locator(".drawer:visible,.chat-log:visible").count())
      throw new Error("マージ前の確認で別の PR または別の判断が開いた");
    await button("api#101 のレビュー結果を見る");
    if (await page.locator(".prv-detail .btn-primary, .prv-item-human:visible").count() ||
        !(await page.locator(".prv-detail").innerText()).includes("マージまたはクローズされました"))
      throw new Error("終了した PR にマージ前の確認が残った");
    await button("api#120 のレビュー結果を見る");
    await button("レビュー #31");
    await check("pr-before-merge-detail", ".pre-merge .drawer-focus-text");
    if (!(await page.locator(".pre-merge .drawer-focus-text").innerText()).includes("notify_segment") ||
        !(await page.locator(".pre-merge .brief-facts").innerText()).includes("切り戻し") ||
        await page.locator(".drawer .brief-check,.drawer .drawer-src-link,.drawer .ckp-links button").count() ||
        (await page.locator(".drawer-body").innerText()).includes("マージ可"))
      throw new Error("レビュー完了の報告にマージ前の確認が埋もれたか、PR操作が重複");
    await button("PR を開く");
    if (await page.evaluate(() => window.prLinks.join()) !== "https://github.com/example/api/pull/120,https://github.com/example/api/pull/120")
      throw new Error("完了詳細から対象の PR だけを開けない");
    await click(".pre-merge .result-body summary");
    if (!(await page.locator(".pre-merge .result-body p").innerText()).includes("マージ可（head 4f2a9c1）"))
      throw new Error("確認の根拠となるレビュー原文が失われた");
    await button("詳細を閉じる");
    await click(".prv-toolbar button");
    await check("checklist", ".phr-tabs [aria-selected=true]");
  }
  if (group === "automation") {
    await open("workflow-draft");
    await button("オートメーション");
    await button("ノードを追加");
    await page.getByRole("menuitem",{name:"条件",exact:true}).click();
    const title = page.getByRole("textbox",{name:"名前",exact:true});
    await title.fill("予約がある注文");
    const verifyDraft = async () => {
      const status = page.locator(".wf-save [role=status]");
      if (await title.inputValue() !== "予約がある注文" || await status.innerText() !== "未保存" ||
          !await status.evaluate(el => el.getBoundingClientRect().height < 2 * parseFloat(getComputedStyle(el).fontSize))) {
        throw new Error("条件の下書きが消えたか、未保存の表示が縦に崩れた");
      }
    };
    await button("設定");
    await button("設定する");
    await button("オートメーションに戻る");
    await verifyDraft();
    await button("ボード");
    await button("オートメーション");
    await verifyDraft();
    await check("workflow-draft",".wf-save [role=status]");
    const source = page.getByRole("combobox", { name:"接続元", exact:true });
    if (!(await page.locator(".wf-link-issue").innerText()).includes("入口が未接続") ||
        await page.locator(".wf-edge[data-incoming]").count() ||
        (await source.locator("option").allTextContents()).some(text => /予約がある注文|収集役/.test(text))) {
      throw new Error("未接続の条件に、同じ工程や別の階層からつなげてしまう");
    }
    await source.selectOption({label:"収集 · GitHub の変化"});
    await check("workflow-connected", ".wf-incoming .wf-links li");
    await verifyDraft();
    if (await source.count() || await page.locator(".wf-link-issue").count() ||
        await page.locator(".wf-edge[data-incoming]").count() !== 1 ||
        !await page.locator(".wf-edge[data-incoming] .wf-edge-line").evaluate(line => {
          const area = line.closest(".wf-area").getBoundingClientRect();
          const edge = line.getBoundingClientRect();
          return edge.left >= area.left && edge.right <= area.right && edge.top >= area.top && edge.bottom <= area.bottom;
        }) ||
        !await page.locator(".wf-incoming:focus .wf-links").filter({hasText:"収集 · GitHub の変化"}).count() ||
        await page.locator(".wf-last-run").count()) {
      throw new Error("新しい接続が図と入口に反映されないか、未実行の工程に実行記録がある");
    }
    await page.evaluate(() => window.dispatchEvent(new Event("workflow-revised")));
    await check("workflow-conflict",".wf-conflict");
    if (!await page.locator(".wf-save button").isDisabled() || await title.inputValue() !== "予約がある注文") {
      throw new Error("他の更新を上書きできるか、先に下書きが消えた");
    }
    await button("下書きを破棄して最新の図を開く");
    await page.locator(".wf-conflict").waitFor({state:"detached"});
    if (await page.locator(".wf-save [role=status]").count() || !await page.locator(".wf-node-title").filter({hasText:"注文を収集"}).count()) {
      throw new Error("最新の保存に戻れない");
    }
    await click('.wf-node[data-node-id="every_5min"] .wf-node-title');
    await title.fill("予約がある注文");
    await check("workflow-name",'.wf-node[data-node-id="every_5min"] .wf-node-title');
    if (!/^最終実行 /.test(await page.locator(".wf-last-run").innerText()) ||
        !(await page.locator(".rl-empty").innerText()).includes("実行の記録はありません") ||
        await page.locator(".wf-link-issue").count()) throw new Error("履歴がない階層できっかけを未実行・未接続と誤認");
    if (await page.locator('.wf-node[data-node-id="every_5min"] .wf-node-title').innerText() !== "予約がある注文") {
      throw new Error("変更した起点名が図の中で確認できない");
    }
    await open("flow");
    await button("オートメーション");
    await check("workflow", ".wf-node-title");
    await checkEngine(page);
    await checkNodeZoom(page);
    await button("ノードを追加");
    await check("add-node", ".wf-menu-item");
    await button("ノードを追加");
    await button("この図について");
    await check("help", ".wf-inspector");
    await button("パネルを閉じる");
    await click(".wf-node-title");
    await check("inspector", ".wf-inspector");
    if (await page.locator(".rl-toggle[aria-expanded=false]").count()) await click(".rl-toggle");
    await click(".rl-item.is-running .rl-row");
    await check("log", ".rl-detail");
    if (await page.locator(".wf-inspector:visible").count() ||
        await page.locator(".rl-item.is-open").count() !== 1 || !await page.locator(".wf-node.on-trace").count()) {
      throw new Error("実行履歴と選択中の経路が対応していない");
    }
    const selected = page.locator(".rl-item.is-open");
    const [main] = await selected.locator(".rl-text").allTextContents();
    if (main && (await selected.locator(".rl-acts li:last-child > span, .rl-step-text").allTextContents()).includes(main)) {
      throw new Error("選んだ操作の二重表示");
    }
    await page.evaluate(() => window.dispatchEvent(new Event("run-arrives")));
    await page.locator(".rl-item.is-running").nth(1).waitFor();
    if (await page.locator(".rl-empty").count() || !(await page.locator(".rl-sum").innerText()).includes("2件が実行中"))
      throw new Error("新しい実行が届いても記録と件数が更新されない");
    if (!(await selected.locator(".rl-row").innerText()).includes("#30") ||
        !await page.locator('.wf-node[data-node-id=execute].on-trace .wf-log-link[aria-expanded=true]').count())
      throw new Error("新しい実行が来た時に選択中の仕事が変わった");
    await page.locator(".rl-row").filter({hasText:"注文履歴の絞り込み"}).filter({hasText:"完了"}).first().click();
    await check("completed-log", ".rl-item.is-open .rl-detail");
    await click(".rl-item.is-error .rl-row");
    await check("failed-log", ".rl-item.is-error.is-open .rl-detail");
    if (!await page.locator(".rl-item.is-error.is-open").evaluate(row => {
      const top = row.getBoundingClientRect().top - row.parentElement.getBoundingClientRect().top;
      return top >= 0 && Math.abs(top - parseFloat(getComputedStyle(row).scrollMarginBlockStart)) < 1;
    }))
      throw new Error("エラーの上に前の実行履歴が残っている");
    if (!await page.locator(".wf-node[data-state=error].on-trace").count()) throw new Error("失敗した実行と図が対応しない");
    const failedNode = page.locator(".wf-node[data-state=error].on-trace");
    if (!await failedNode.locator(".wf-node-sub").filter({hasText:"領収書の宛名が空の時の表示"}).count() ||
        await failedNode.evaluate(el => el.matches(".is-running") || !!el.querySelector(".wf-doing")))
      throw new Error("過去のエラーに実行中の別件の件名や光が重なった");
    await button("収集の中を開く");
    await check("collect",".wf-crumb.is-here");
    await checkNodeZoom(page);
    await page.getByRole("button", {name:/^(全体を表示|原寸で表示)$/}).click();
    await check("collect-full",".wf-crumb.is-here");
    for (const [label, name] of [["整理","organize"],["遂行","execute"]]) {
      await click("button.wf-crumb");
      await button(label+"の中を開く");
      await check(name,".wf-crumb.is-here");
      await checkNodeZoom(page);
      const size = page.viewportSize();
      if (name === "organize" && size.width === 1280) {
        try {
          for (const [width, height] of [[1100,700],[1366,768]]) {
            await page.setViewportSize({width, height});
            await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
            const errors = await checkPriority(page, name);
            if (errors.length) throw new Error(width + "×" + height + " " + errors.join(", "));
          }
        } finally { await page.setViewportSize(size); }
      }
      await page.getByRole("button", {name:/^(全体を表示|原寸で表示)$/}).click();
      await check(name+"-full",".wf-crumb.is-here");
    }
  }
  if (group === "settings") {
    await open();
    await click('[aria-label^="仕事の実績を開く"]');
    await check("effort", ".effort-result");
    await click(".effort-breakdown summary");
    await check("effort-detail", ".effort-breakdown[open]");
    await click(".effort-breakdown summary");
    if (!await page.locator(".effort-list .effort-reason.is-issue").filter({hasText:"結果報告が作成時刻より前です"}).count()) {
      throw new Error("完了に含まれるが追加対応なしには含まれない仕事の理由がない");
    }
    await page.locator(".effort-list-head select").selectOption("independent");
    await check("effort-independent", ".effort-list > button");
    if (await page.locator(".effort-list > button").count() !== 3 || await page.locator(".effort-list .effort-reason.is-issue").count()) throw new Error("実績の内訳が一致しない");
    const review = page.locator(".effort-list > button").filter({hasText:"#31 レビュー"});
    if (await review.locator(".effort-reason").innerText() !== "レビュー完了 · マージ前に人の確認あり")
      throw new Error("レビューの完了とマージ前の確認を区別できない");
    await review.click();
    if (await page.locator(".effort:visible").count() || await page.locator(".drawer-id").innerText() !== "#31")
      throw new Error("実績から該当するレビューを開けない");
    await button("詳細を閉じる");
    await click('[aria-label^="仕事の実績を開く"]');
    await button("実績を閉じる");
    await button("設定");
    await check("settings", ".settings-provider");
    await click(".pstack-details summary");
    await check("pstack", ".pstack-details[open] summary");
    await open("pstack-worker");
    await button("設定");
    await click(".pstack-use summary");
    await check("pstack-usage", '.pstack-task[data-ticket-id="13"]');
    await click('.pstack-task[data-ticket-id="13"]');
    await page.locator(".drawer .guide-trigger").waitFor();
    if (await page.locator(".settings:visible").count() || await page.locator(".drawer-id").innerText() !== "#13") throw new Error("設定から対象の仕事を開けない");
    await button("設定");
    await page.locator(".settings").waitFor();
    await page.keyboard.press("Escape");
    await page.locator(".settings").waitFor({state:"detached"});
    if (!await page.locator(".drawer .guide-trigger").count()) throw new Error("設定と一緒に仕事も閉じられた");
    await button("詳細を閉じる");
    await button("設定");
    // 初期設定の演出を有効にした状態でも、変更したい項目は一度に選べること。
    await page.emulateMedia({reducedMotion:"no-preference"});
    await button("設定する");
    await page.locator(".ob-four-open").first().waitFor();
    const choices = await page.locator(".ob-four .settings-section").evaluateAll(nodes => nodes.map(item => ({
      delay: Math.max(0,...item.getAnimations().map(a => a.effect.getTiming().delay)),
      opacity: Number(getComputedStyle(item).opacity),
    })));
    if (choices.length !== 4 || choices.some(c => c.delay > 0 || c.opacity < 0.99)) {
      throw new Error("手動設定への入口が揃わない " + JSON.stringify(choices));
    }
    await page.emulateMedia({reducedMotion:"reduce"});
    if (await page.locator(".ob-chat[data-turn=ask] .composer textarea:visible").count() !== 1)
      throw new Error("固定の案内に応答待ちが発生し、編集の依頼を入力できない");
    await check("customize", ".ob-four-open");
    for (const [i,name] of ["profile","policy","edit-flow","edit-phases"].entries()) {
      if (i) {
        await open();
        await button("設定");
        await button("設定する");
      }
      await page.locator(".ob-four-open").nth(i).click();
      if (await page.locator(".ob-chat:visible").count() || await page.locator(".ob-hand-nav:visible").count() !== 1)
        throw new Error(name + " 編集中の誘導が重複");
      if (name === "policy" && !(await page.locator(".ob-hand-policy .ob-hand-scope").innerText()).includes("承認"))
        throw new Error("自走方針と操作の承認の違いが不明");
      await check(name, [".ob-hand textarea", ".ob-hand textarea", ".ob-hand .wf-node-title", ".ob-hand .prc-head"][i]);
    }
  }
  if (group === "setup") {
    await page.emulateMedia({reducedMotion:"no-preference"});
    await open("setup2");
    await page.locator(".ob-scope").waitFor();
    await page.locator(".ob-actions .btn-primary").click();
    await page.locator(".ob-docsec .settings-edited").waitFor();
    await page.locator(".ob-actions .composer textarea").waitFor();
    // Enter 後の帯は親と子の高さが順に変わる。アニメーションを早送りせず、実際の配置で測る。
    await page.evaluate(async () => {
      await Promise.all(document.getAnimations().filter(a => Number.isFinite(a.effect?.getComputedTiming().endTime))
        .map(a => a.finished.catch(() => undefined)));
      await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
    });
    const inEditor = await page.locator(".ob-docsec .settings-edited").evaluate(marker => {
      const line = marker.closest(".ob-line").getBoundingClientRect();
      const box = marker.closest(".ob-doc").getBoundingClientRect();
      return {top:line.top-box.top, bottom:box.bottom-line.bottom};
    });
    if (inEditor.top < 1 || inEditor.bottom < 1)
      throw new Error("入力欄が開いたあと追記行が文書内で欠ける " + JSON.stringify(inEditor));
    await check("setup-policy-motion", ".ob-docsec .settings-edited");
    const policy = page.locator(".ob-doc[role=textbox]");
    await policy.focus();
    await policy.press("Control+Home");
    await page.waitForFunction(() => document.querySelector(".ob-doc[role=textbox]")?.scrollTop === 0);
    const size = page.viewportSize();
    await page.setViewportSize({ ...size, height:size.height+20 });
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    if (await policy.evaluate(el => el.scrollTop !== 0)) throw new Error("手で読み直している方針の先頭から追記へ戻ってしまう");
    await page.setViewportSize(size);
    await page.emulateMedia({reducedMotion:"reduce"});
    await open("setup-policy-long");
    const rules = page.locator(".ob-doc[role=textbox]");
    await rules.focus();
    await rules.press("Control+End");
    await page.waitForFunction(() => {
      const el = document.querySelector(".ob-doc[role=textbox]");
      return el && el.scrollHeight - el.scrollTop <= el.clientHeight + 1;
    });
    await check("setup-policy-long", ".ob-actions .btn-primary");
    if (!(await rules.locator(".ob-line").last().innerText()).includes("店長の確認") ||
        !(await page.locator(".ob-docsec > h3").innerText()).includes("現在"))
      throw new Error("現在の方針と末尾の条件が確認できない");
    for (let i = 0; i <= 4; i++) {
      await open("setup" + i);
      await check("setup-" + i, ".ob-actions .btn-primary");
      if ((i === 1 || i === 2) && await page.locator(".ob-docsec button:disabled, .ob-actions-in button:disabled").count())
        throw new Error("初期設定の例に操作できないボタンがある");
      if (i === 2 && (!(await page.locator(".ob-docsec .settings-note").innerText()).includes("承認設定は変わりません") ||
          !(await page.locator(".ob-docsec > h3").innerText()).includes("既定")))
        throw new Error("既定の方針と操作の承認の区別がない");
      if (i === 2) {
        if ((await page.locator(".ob-scope dt").allTextContents()).join() !== "実行役に任せる,人が判断する")
          throw new Error("人の判断と任せる作業が分かれていない");
        await button("方針の全文");
        await check("setup-policy-full", ".ob-actions .btn-primary");
        if (await rules.locator(".ob-line").count() !== 6 || !(await rules.innerText()).includes("force push"))
          throw new Error("実行役の既定の方針を省かずに読めない");
        await button("要点に戻る");
        await page.locator(".ob-scope").waitFor();
        await click(".ob-actions .btn-primary");
        await check("setup-policy-added", ".ob-docsec .settings-edited");
        const gap = await page.locator(".ob-docsec").evaluate(doc => {
          const stage = doc.closest(".ob-scene").getBoundingClientRect();
          const box = doc.getBoundingClientRect();
          return Math.min(box.top - stage.top, stage.bottom - box.bottom);
        });
        if (gap < 8) throw new Error("追記した方針の見出しや入力欄が画面の端に寄りすぎている");
        if (await page.locator(".ob-scope").count() ||
            !(await rules.locator(".ob-line:has(.settings-edited)").innerText()).includes("本番のデータ"))
          throw new Error("前の章で任せなかった条件が本文で見つからない");
      }
    }
    for (const [i, prefix] of ["次へ","次へ","特にありません","特にありません","これでいい","ボードを使い始める"].entries()) {
      await page.getByRole("button", {name:new RegExp("^"+prefix)}).first().click();
      const primary = i === 5 ? ".chat-log > .msg-assistant:last-child"
        : i >= 1 && i <= 3 ? ".ob-actions .composer textarea" : ".ob-actions .btn-primary";
      await check("setup-finish-" + i, primary);
      if (i === 4 && await page.locator(".ob-scene .board[inert] :is(.bcols, .tcard-answer):visible").count())
        throw new Error("使い始める前の見本に操作できない列やボタンが出ている");
    }
  }
}
