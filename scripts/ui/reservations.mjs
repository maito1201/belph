import { checkColumns } from "./kanban.mjs";
import { checkTicketMotion, checkTransferToDetail } from "./ticketMotion.mjs";

// 同じ更新時刻を待つ仕事と、本人への問いが混在する場合。詳細から戻った時も選択を変えない。
export async function checkReservations({ page, open, check }) {
  await open("shared-reset");
  const question = page.locator('.attention-list [data-ticket="9"]');
  const group = page.locator(".resume-together");
  const submit = group.locator(".btn-primary");
  const actions = () => page.evaluate(() => window.reservationActions);
  const checkTickets = async () => {
    const ids = await page.locator(".board-content [data-ticket]").evaluateAll(nodes => nodes.map(n => n.dataset.ticket));
    if (ids.join() !== "9,13,18,19" || !(await question.innerText()).includes("予約分も含めますか？"))
      throw new Error("質問の優先順位か予約対象の順にずれ、欠落、重複");
  };
  const selection = async expected => {
    const checked = await group.locator("input:checked").evaluateAll(nodes => nodes.map(n => n.value));
    if (checked.join() !== expected.join() || await submit.innerText() !== expected.length + "件を1回ずつ予約" ||
        !await submit.isEnabled() || (await actions()).calls.length)
      throw new Error("予約の選択・件数が不一致か、確定する前に予約または実行された");
  };
  await check("reserve-group", ".resume-together .btn-primary");
  await checkTickets();
  await selection([13,18,19]);
  // 質問と予約は別のカード。文字をそれぞれの内側に収め、選択と詳細の操作を区切る。
  await page.locator(".attention-list .bcol-body").evaluate(body => {
    const rect = el => el.getBoundingClientRect();
    const card = body.querySelector('[data-ticket="9"]');
    const panel = body.querySelector(".resume-together");
    const inside = (owner, item) => {
      const box = rect(owner), r = rect(item);
      return r.width > 0 && r.height > 0 && r.left >= box.left + 3 && r.right <= box.right - 3 &&
        r.top >= box.top - 1 && r.bottom <= box.bottom + 1;
    };
    if (rect(panel).top < rect(card).bottom + 3 ||
        [".tcard-id",".tcard-title",".tcard-focus-text"].some(s => !inside(card, card.querySelector(s))) ||
        [".resume-timing span","time",".btn-primary"].some(s => !inside(panel,panel.querySelector(s))))
      throw new Error("質問と予約の領域や文字の余白が不足");
    const choices = [...panel.querySelectorAll(".resume-row")];
    const starts = choices.map(row => {
      const input = row.querySelector("input");
      const button = row.querySelector("button[data-ticket]");
      const number = button.querySelector(".num");
      const title = button.querySelector("span:nth-child(2)");
      if (number.innerText.trim() !== "#" + button.dataset.ticket || input.value !== button.dataset.ticket ||
          !title.innerText.trim() || [number, title, input].some(item => !inside(panel,item)) ||
          rect(input).right > rect(button).left || rect(number).right + 2 > rect(title).left)
        throw new Error("再開する仕事のチェック欄、番号、件名が一致しないか重なっている");
      return rect(title).left;
    });
    if (choices.length !== 3 || Math.max(...starts) - Math.min(...starts) > 2)
      throw new Error("予約する3件の件名が同じカード内で揃わない");
  });
  const timing = group.locator("time");
  const {reset} = await actions();
  if (Date.parse(await timing.getAttribute("datetime")) !== reset * 1000 ||
      !(await timing.innerText()).includes("09:30 以降に再開可能") || !(await group.innerText()).includes("利用枠の更新待ち") ||
      await page.locator(".board-resume").count() ||
      (await question.boundingBox()).y + (await question.boundingBox()).height > (await group.boundingBox()).y + 1)
    throw new Error("予約より前に本人の問いが読めないか、共通の停止理由・更新予定がない");

  await group.locator('input[type=checkbox][value="19"]').uncheck();
  await check("reserve-pick", ".resume-together .btn-primary");
  await selection([13,18]);
  const before = await Promise.all([question.boundingBox(), group.boundingBox()]);
  await page.getByRole("button", { name:"状態の通知 4件" }).click();
  const mark = page.getByRole("button", { name:"通知4件を既読にする" });
  await check("reserve-updates", ".attention-notices button + button");
  await checkTickets();
  await selection([13,18]);
  if (await page.locator(".update-ticket, .board-updates").count() || (await actions()).notices.length ||
      !(await page.locator(".attention-notices").innerText()).includes("実行中 → 要対応") ||
      Date.parse(await timing.getAttribute("datetime")) !== reset * 1000)
    throw new Error("同じ仕事を並べ直したか、停止と質問の変更前・更新予定が不明か、勝手に既読");
  await mark.click();
  await page.locator(".attention-notices").waitFor({state:"detached"});
  const after = await Promise.all([question.boundingBox(),group.boundingBox()]);
  const {notices} = await actions();
  if (notices.length !== 1 || notices[0].args[0].sort().join() !== "41,42,43,44" ||
      after.some((box,i) => Math.abs(box.y-before[i].y) > 0.5 || Math.abs(box.x-before[i].x) > 0.5))
    throw new Error("既読にした通知が対象と違うか、質問や選びかけの仕事が動いた");
  await checkTickets();
  await selection([13,18]);
  const second = group.locator('[data-ticket="18"]');
  await second.click();
  await check("reserve-group-detail", '.drawer[aria-label^="#18 "] .schedule-resume');
  await checkTickets();
  if (await second.getAttribute("aria-current") !== "true" ||
      !(await page.locator(".drawer-title").innerText()).includes("返品分の在庫を照合") ||
      !(await page.locator(".drawer .schedule-resume").innerText()).includes("09:30") ||
      await group.locator("input:visible, .btn-primary:visible").count())
    throw new Error("選択と詳細が一致しないか、個別予約と一括予約が重複");
  await page.keyboard.press("Escape");
  await group.locator('[data-ticket="18"]:focus').waitFor();
  await selection([13,18]);
  await submit.click();
  await page.locator('.bcols [data-ticket="13"]:focus, .bcols [data-ticket="18"]:focus').waitFor();
  await check("reserve-result", '.attention-list [data-ticket="19"] .tcard-answer');
  await checkColumns(page, ["要対応","再開予定"]);
  const {calls} = await actions();
  if (calls.length !== 1 || calls[0].method !== "scheduleResumesOnce" || calls[0].args[1] !== reset ||
      calls[0].args[0].map(item => item.taskId).join() !== "13,18")
    throw new Error("選んだ2件の一括予約以外の操作が実行された");
  const scheduled = await page.locator(".bcols [data-ticket]").allInnerTexts();
  if (scheduled.length !== 2 || scheduled.some(text => !text.includes("09:30 以降に1回だけ再開")) ||
      await group.count() || await page.locator(".attention-list [data-ticket]").count() !== 2 ||
      !(await question.innerText()).includes("予約分も含めますか？") ||
      !(await page.locator('.attention-list [data-ticket="19"]').innerText()).includes("再開方法を選ぶ") ||
      await page.getByRole("switch", {name:"自動実行"}).getAttribute("aria-checked") !== "false")
    throw new Error("予約した2件、除外した仕事、元の質問、自動実行の状態が不正");
  await page.locator('[aria-label^="仕事の実績を開く"]').click();
  await check("reserve-effort", ".effort-result");
  const rows = await page.locator(".effort-list > button").allInnerTexts();
  if (rows.length !== 2 || rows.some(text => !text.includes("再開予約済み") || text.includes("対応中")) ||
      !(await page.locator(".effort-result").innerText()).includes("追加対応 2回") ||
      !(await page.locator(".effort-result").innerText()).includes("仕事別の合計"))
    throw new Error("再開の予約を実行中と誤認したか、仕事ごとの予約回数が読めない");
  await open("shared-updates");
  await group.locator('input[value="19"]').uncheck();
  await page.locator(".board-updates summary").click();
  await check("reserve-mixed",".update-list .resume-timing time");
  await selection([13,18]);
  const rowsInOrder = () => page.locator(".board-content [data-ticket]").evaluateAll(nodes => nodes.map(n => n.dataset.ticket).join());
  if (await rowsInOrder() !== "9,13,18,19,8") throw new Error("問い、一括予約、完了の順序と件数が不正");
  await page.locator(".update-filter select").selectOption("done");
  if (await rowsInOrder() !== "8" || await group.count()) throw new Error("別の条件に絞っても一括予約が見える");
  await page.locator(".update-filter select").selectOption("all");
  await selection([13,18]);
  await page.locator('[data-ticket="9"]').focus();
  for (const id of [13,18,19,8]) {
    await page.keyboard.press("ArrowDown");
    await page.locator('[data-ticket="' + id + '"]:focus').waitFor();
  }
  if ((await actions()).calls.length) throw new Error("更新を追っただけで予約された");
  await submit.click();
  await page.locator('.update-ticket[data-ticket="13"]:focus, .update-ticket[data-ticket="18"]:focus').waitFor();
  await check("reserve-mixed-result", ".board-updates[open] .update-list");
  const confirmed = await actions();
  const reserved = page.locator('.update-ticket[data-ticket="13"],.update-ticket[data-ticket="18"]');
  if (confirmed.calls.length !== 1 || confirmed.calls[0].method !== "scheduleResumesOnce" ||
      confirmed.calls[0].args[0].map(item => item.taskId).join() !== "13,18" ||
      confirmed.calls[0].args[1] !== confirmed.reset || confirmed.notices.length ||
      await reserved.count() !== 2 || await reserved.locator(".update-question").count() ||
      (await reserved.allInnerTexts()).some(text => !text.includes("09:30 以降に1回だけ再開")) ||
      !(await page.locator('.update-ticket[data-ticket="19"]').innerText()).includes("再開待ち") ||
      await rowsInOrder() !== "9,19,8,18,13")
    throw new Error("更新一覧での一括予約後に未処理と予約済みの区別、優先順、時刻、通知が変わった");
  await open("one-notice");
  await page.getByRole("button", { name:"状態の通知 1件" }).click();
  await check("notice-question", ".attention-notices button + button");
  await page.getByRole("button", { name:"通知1件を既読にする" }).click();
  await page.locator(".attention-list .bcol-head:focus").waitFor();
  if (await rowsInOrder() !== "9" || await page.locator(".board-updates,.drawer,.attention-notices").count() ||
      (await actions()).calls.length || (await actions()).notices[0].args[0].join() !== "41")
    throw new Error("通知の既読で本人の問いを処理したか、回答に戻れない");
  await page.keyboard.press("Tab");
  await page.locator('.attention-list [data-ticket="9"]:focus').waitFor();
  await page.keyboard.press("Enter");
  await page.locator('.drawer[aria-label^="#9 "]').waitFor();
  for (const single of [true,false]) await checkTransferToDetail(page, open, single);
  await checkTicketMotion(page, open);
  await check("reserve-unread-result", '.bcols [data-ticket="18"] .tcard-title');
  await checkColumns(page, ["要対応","再開予定"]);
  const arrived = page.locator('.bcols [data-ticket="18"]');
  await arrived.click();
  await check("reserve-arrival-detail", ".drawer .drawer-focus-text");
  if (!(await page.locator(".drawer .resume-reservation").innerText()).includes("自動実行オフでも予約は有効") ||
      !(await page.locator(".drawer-title").innerText()).includes("返品分の在庫を照合") ||
      !(await page.locator(".drawer-focus-text").innerText()).includes("09:30 以降に1回だけ再開"))
    throw new Error("移動後に開いた仕事か予約時刻が違う");
  await page.keyboard.press("Escape");
  await page.locator('.bcols [data-ticket="18"]:focus').waitFor();
  // マウスのフォーカス移動を伴わずカードを起動した場合も、開いた本人の仕事に戻る。
  await page.locator('.bcols [data-ticket="13"]').focus();
  await arrived.evaluate(button => button.click());
  await page.locator('.drawer[aria-label^="#18 "]').waitFor();
  await page.keyboard.press("Escape");
  await page.locator(".drawer").waitFor({state:"detached"});
  const focused = await page.evaluate(() => document.activeElement.dataset.ticket);
  if (focused !== "18") throw new Error("詳細を閉じると別の仕事に戻った " + focused);
  if ((await actions()).notices.length || (await actions()).calls.length !== 1)
    throw new Error("予約の確認で未読通知か実行状態が変わった");
}
