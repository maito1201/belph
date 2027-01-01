// 離席中に同じ資料の操作が変わる。経路の途中で画面を読み込み直さない。
export async function checkApprovalReturn({ page, open, check, ticket, button }) {
  const request = page.locator('.attention-list .approval-ticket[data-ticket="18"]');
  const other = page.locator('.drawer [data-jump="reply"]');
  const calls = () => page.evaluate(() => window.readHistory);
  const ids = () => page.locator(".attention-list [data-ticket]").evaluateAll(cards =>
    cards.map(card => card.dataset.ticket).join());
  // 完了の手応えは右側に残し、左の次の仕事を探し直させない。
  async function finishReview(motion) {
    const before = await page.evaluate(() => {
      const top = selector => document.querySelector(selector).getBoundingClientRect().top;
      return {anchors:[".bcol-head", '[data-ticket="9"]', '[data-ticket="35"]'].map(s => top(".attention-list " + s)),
        report:top(".drawer-focus-text")};
    });
    await button("確認済みにして完了に移す");
    await detail.getByText("違いを確認済み", {exact:true}).waitFor();
    const issue = await page.evaluate(({before, motion}) => {
      const board = document.querySelector(".board");
      const selected = board.querySelector('.bcol-done [data-ticket="18"][aria-current=true]');
      const next = board.querySelector(".attention-list");
      if (!selected || board.querySelectorAll('[data-ticket="18"]').length !== 1 ||
          next?.querySelector(".bcol-count")?.textContent !== "2") return "完了先か残件数が異なる";
      const anchors = [next.querySelector(".bcol-head"), ...next.querySelectorAll("[data-ticket]")];
      const frame = board.getBoundingClientRect();
      const issue = () => {
        if (anchors.length !== before.anchors.length || anchors.some((el,i) =>
            Math.abs(el.getBoundingClientRect().top - before.anchors[i]) > 1)) return "確認したら次の要対応が動いた";
        for (const el of [...anchors,selected]) {
          const r = el.getBoundingClientRect();
          if (r.top < frame.top || r.bottom > frame.bottom ||
              !el.contains(document.elementFromPoint(r.x + r.width/2, r.y + r.height/2))) return "残件と完了先が同時に読めない";
        }
        if (Math.abs(document.querySelector(".drawer-focus-text").getBoundingClientRect().top - before.report) > 1)
          return "確認時に読んでいた報告が動いた";
      };
      const original = issue();
      if (original) return original;
      const active = selected.getAnimations().find(a => a.id === "ticket-moved");
      if (!motion && active) return "動きを減らしても完了を演出した";
      if (motion && !active) return "完了先の手がかりがない";
      if (active) for (const ratio of [0,0.5,1]) {
        active.currentTime = ratio * active.effect.getTiming().duration;
        if (ratio === 0) {
          const probe = document.createElement("span");
          probe.style.color = "var(--st-done)";
          selected.append(probe);
          const expected = getComputedStyle(probe).color;
          probe.remove();
          if (!getComputedStyle(selected).boxShadow.includes(expected)) return "完了の印が確定した状態と異なる";
        }
        if (issue()) return issue();
      }
      const list = next.querySelector(".bcol-body");
      const height = list.style.maxHeight;
      const y = list.scrollTop;
      try {
        list.style.maxHeight = "96px";
        list.scrollTop = 110;
        if (issue() !== "確認したら次の要対応が動いた") return "完了欄への自動スクロールを見逃した";
      } finally { list.style.maxHeight = height; list.scrollTop = y; }
    }, {before, motion});
    if (issue) throw new Error(issue);
    if (motion) await page.emulateMedia({reducedMotion:"reduce"});
  }
  const trigger = name => page.evaluate(event => window.dispatchEvent(new Event(event)), name);
  const subject = async (action, extra) => {
    const problem = await request.evaluate((row, {action, extra}) => {
      const verb = row.querySelector(".file-request .tcard-focus-text");
      const name = row.querySelector(".file-target strong");
      const parent = row.querySelector(".file-target span");
      const note = row.querySelector(".file-scope");
      const first = node => node.getBoundingClientRect().top;
      const size = node => parseFloat(getComputedStyle(node).fontSize);
      const weight = node => parseFloat(getComputedStyle(node).fontWeight);
      function issue() {
        if (verb?.innerText !== action) return "操作の取り違え";
        if (name?.innerText !== "新刊の在庫.csv" || parent?.textContent !== "D:\\書店\\仕入れ\\") return "対象の取り違え";
        if (!(first(verb) < first(name) && first(name) < first(parent)) ||
            size(verb) <= size(parent) || weight(verb) <= weight(parent)) return "操作がパスに埋もれる";
        if ((note?.innerText ?? "") !== extra) return "再読み込みの許可範囲";
        const label = row.getAttribute("aria-label");
        if (!label?.includes(action) || !label.includes(name.innerText)) return "操作の読み上げ";
      }
      const original = issue();
      if (original) return original;
      // 実際に問題となった、同じパスのまま操作の違いが補足に埋もれる状態。
      const before = verb.style.fontSize;
      try {
        verb.style.fontSize = size(parent) + "px";
        if (issue() !== "操作がパスに埋もれる") return "主従の逆転を見逃した";
      } finally { verb.style.fontSize = before; }
      if (extra) {
        try {
          verb.textContent = "読み取り";
          if (issue() !== "操作の取り違え") return "前回の操作の流用を見逃した";
        } finally { verb.textContent = action; }
      }
      return issue();
    }, {action, extra});
    if (problem) throw new Error(problem);
  };

  await open("read-return");
  await request.waitFor();
  await subject("読み取り", "");
  await check("read-request", ".file-target");
  await ticket(18);
  await page.locator(".appr-read input").check();
  await button("再読み込みも許可");
  await page.locator(".read-toggle").waitFor();
  await button("詳細を閉じる");
  await page.locator('.bcol-running [data-ticket="18"]').waitFor();
  await trigger("reread-file");
  await ticket(13);
  const draft = "店舗ごとの内訳もお願いします";
  await other.fill(draft);
  if (await ids() !== "9,35" || (await calls()).length !== 1) throw new Error("許可範囲内で再び本人を呼んだ");
  await trigger("edit-file");
  await request.waitFor();
  await check("edit-arrives", ".approval-kind");
  if (await ids() !== "18,9,35" || await other.inputValue() !== draft ||
      !await other.evaluate(node => document.activeElement === node) ||
      !(await request.locator(".approval-kind").innerText()).includes("新刊の在庫.csv"))
    throw new Error("新しい申請で別件の入力を妨げたか、編集対象を見失った");
  await button("詳細を閉じる");
  await page.locator(".has-composer .file-request").waitFor();
  await subject("編集のためのアクセス", "再読み込みは許可済み");
  await check("edit-return", ".file-scope");
  await ticket(18);
  await page.locator(".read-toggle").click();
  await page.getByText("自動許可 1回", {exact:true}).waitFor();
  await page.keyboard.press("Escape");
  if (await page.locator(".appr-read").count() || await page.locator(".appr-operation strong").innerText() !== "編集のためのアクセス")
    throw new Error("再読と編集の混同");
  const response = "在庫表は変更せず、差を報告してください";
  await page.locator(".appr-reason").fill(response);
  await button("却下して送信");
  await page.locator('.bcol-running [data-ticket="18"][aria-current=true]').waitFor();
  await check("edit-denied", ".brief-pending");
  const pending = page.locator(".brief-pending");
  if (await pending.locator("[role=status]").innerText() !== "却下済み · 指示は送信待ち" ||
      !(await pending.innerText()).includes(response) || await pending.locator("button").innerText() !== "指示の送信を取り消す" ||
      await page.locator(".from-user").count()) throw new Error("却下と指示の到着が区別できない");
  await button("詳細を閉じる");
  await page.locator('.bcol-running [data-ticket="18"]:focus').waitFor();
  if (!(await page.locator('[data-ticket="18"]').innerText()).includes("送信待ち 1件")) throw new Error("看板で未送信の指示が見えない");
  const decisions = await calls();
  if (await ids() !== "9,35" || JSON.stringify(decisions) !== JSON.stringify([
    ["a-1", true, null, true], ["edit-2", false, response],
  ])) throw new Error("判断の対象・範囲・回数または残件が異なる " + JSON.stringify(decisions));
  await ticket(13);
  if (await other.inputValue() !== draft) throw new Error("別の仕事に戻ると下書きが消えた");
  await ticket(18);
  const original = await pending.locator("[data-instruction-id] p").boundingBox();
  await trigger("relay-feedback");
  await check("edit-relayed", ".from-user");
  const delivered = await page.locator(".from-user p").boundingBox();
  if (!original || !delivered || Math.abs(delivered.x - original.x) > 1 || Math.abs(delivered.y - original.y) > 1)
    throw new Error("送信時に指示本文の位置が変わった " + JSON.stringify({original, delivered}));
  const sent = await page.locator(".from-user").innerText();
  if (!sent.includes("に却下 · 指示を送信済み") || !sent.includes(response) || await pending.count() ||
      await page.locator('[data-ticket="18"]').filter({hasText:"送信待ち"}).count()) throw new Error("送信後の却下指示の欠落や重複");
  if (!/\d{1,2}:\d{2} に却下$/.test(await page.locator(".from-user time").innerText())) throw new Error("判断時刻を送信時刻に見せている");

  const enterPending = async (compare = false, capture = false) => {
    await open("read-return");
    await ticket(18);
    await page.locator(".appr-read input").check();
    await button("再読み込みも許可");
    await page.locator(".read-toggle").waitFor();
    await trigger("edit-file");
    const option = page.locator(".appr-compare input");
    await page.locator(".appr-reason").waitFor();
    if (await option.count()) throw new Error("却下の指示がないのに照合を求めた");
    await page.locator(".appr-reason").fill(response);
    if (await option.isChecked()) throw new Error("照合が初期状態で有効");
    if (compare) await option.check();
    if (capture) await check("file-consent", ".appr-compare");
    await button("却下して送信");
    await pending.locator("button").waitFor();
  };
  const card = page.locator('.bcol-running [data-ticket="18"]');
  const leave = async () => {
    await button("詳細を閉じる");
    await page.locator('.has-composer [data-ticket="18"]:focus').waitFor();
  };

  // 閉じたまま一度も開き直さず、同じ位置で送信を確認し次の進捗を読む。
  await enterPending();
  await leave();
  await check("edit-on-board", ".tcard-dispatch");
  if (await card.locator(".tcard-dispatch").innerText() !== "送信待ち 1件") throw new Error("送信前に成功を表示");
  await page.emulateMedia({ reducedMotion: "no-preference" });
  try {
    const problem = await page.evaluate(watchDispatch);
    if (problem) throw new Error(problem);
    await check("edit-sent", ".tcard-sent");
    await trigger("inventory-progress");
    await card.getByText("差のある3冊を確認中", {exact:true}).waitFor();
    await check("edit-progress", '[data-ticket="18"] .tcard-focus-text');
    const issue = await page.evaluate(() => {
      const problem = window.checkReported();
      if (problem) return problem;
      // 次の進捗と同時に送信表示が消えた旧状態を、同じ検査で落とす。
      const mark = document.querySelector(".tcard-sent");
      try {
        mark.removeAttribute("data-reported");
        if (window.checkReported() !== "離席中の送信を看板で確認できない") return "送信表示の消失を見逃した";
      } finally { mark.setAttribute("data-reported", "true"); }
      return window.checkReported();
    });
    if (issue || await ids() !== "9,35" || (await calls()).length !== 2) throw new Error(issue || "本人を再度呼んだ");
  } finally {
    await page.emulateMedia({ reducedMotion: "reduce" });
  }
  await ticket(18);
  await page.locator(".from-user").filter({hasText:"指示を送信済み"}).waitFor();
  if (await card.locator(".tcard-sent").count()) throw new Error("詳細の横に送信済みを重複表示");
  await leave();
  await card.locator(".tcard-sent[data-reported]").waitFor();
  if (await card.evaluate(el => el.getAnimations({subtree:true}).some(a => a.id === "feedback-dispatched")))
    throw new Error("開き直しただけで送信成功の動きを再生");

  // Windows の細いスクロールバーは列の内側に幅を取る。重ねて描くブラウザーでも両方を検査する。
  await enterPending();
  await leave();
  const gutter = await page.evaluate(() => {
    for (const lane of document.querySelectorAll(".bcol-body")) {
      if (lane.scrollHeight > lane.clientHeight && lane.offsetWidth === lane.clientWidth) lane.style.paddingInlineEnd = "10px";
    }
    const body = document.querySelector(".bcol-running .bcol-body");
    return body.offsetWidth - body.clientWidth + parseFloat(getComputedStyle(body).paddingInlineEnd);
  });
  if (page.viewportSize().width === 900 && gutter < 9) throw new Error("Windows のスクロールバー幅を再現できない");
  const problem = await page.evaluate(watchDispatch);
  if (problem) throw new Error("スクロールバーあり " + problem);
  await check("edit-gutter", ".tcard-sent");
  await trigger("inventory-progress");
  await card.getByText("差のある3冊を確認中", {exact:true}).waitFor();
  const shifted = await page.evaluate(() => window.checkReported());
  if (shifted) throw new Error("スクロールバーあり " + shifted);

  for (const cancel of [false, true]) {
    await enterPending();
    if (cancel) await button("指示の送信を取り消す");
    else await trigger("unconfirmed-feedback");
    const label = cancel ? "に却下 · 指示の送信を取り消し" : "に却下 · 指示の送信は未確認";
    await page.locator(".from-user > span").filter({hasText:label}).waitFor();
    await check(cancel ? "edit-withdrawn" : "edit-unconfirmed", ".from-user");
    if (await pending.count() || await page.locator(".from-user p").innerText() !== response) throw new Error("却下の指示の消失・重複");
    await leave();
    await trigger("relay-feedback");
    if (await page.locator(".tcard-dispatch").count() || await ids() !== "9,35") throw new Error("取消または未確認の送信を成功扱い");
  }

  const shortcut = page.locator(".file-notice .update-shortcut");
  const detail = page.locator(".file-outcome");
  for (const result of ["changed", "same", "unknown", "off"]) {
    const opted = result !== "off";
    const expected = opted ? result : "unknown";
    await enterPending(opted, result === "changed");
    const history = await calls();
    if (history.length !== 2 || history[1][1] !== false || history[1][2] !== response ||
        (opted ? history[1][4] !== "mock-read-1" : history[1].length !== 3)) throw new Error("照合の同意範囲が違う");
    await leave();
    await trigger("relay-feedback");
    await card.locator(".tcard-sent").waitFor();
    const anchor = page.locator('[data-ticket="9"]');
    const before = await anchor.boundingBox();
    if (result === "off") await anchor.focus();
    await trigger("inventory-" + (opted ? result : "same"));
    const mismatch = result === "changed";
    const entry = mismatch ? page.locator('.attention-list [data-ticket="18"]') : shortcut;
    await entry.waitFor();
    const focused = result === "off" ? anchor : entry;
    if (!await focused.evaluate(node => document.activeElement === node)) throw new Error("照合後に見ていた仕事からフォーカスが外れた " + result);
    const after = await anchor.boundingBox();
    if (!after || before.x !== after.x || before.y !== after.y) throw new Error("新着の照合通知で読んでいた別の仕事が移動 " +
      JSON.stringify({result, before, after, topbar:await page.locator(".topbar .file-notice").count()}));

    if (await ids() !== (mismatch ? "9,35,18" : "9,35") || !(await entry.innerText()).includes("#18") ||
        !(await page.locator(".file-notice .link-btn").innerText()).includes("状態変更5件を既読にする") ||
        await entry.locator("[data-comparison]").getAttribute("data-comparison") !== expected) throw new Error("完了の見落とし、同じ仕事の分割、余分な呼び戻し");
    if (mismatch) {
      if (await shortcut.count() || await page.locator('[data-ticket="18"]').count() !== 1 ||
          !(await entry.innerText()).includes("17行目")) throw new Error("未確認の違いを複数箇所に分散");
      await check("file-notice", ".file-notice");
    }
    await entry.click();
    await detail.locator(".file-direction p").waitFor();
    const problem = await page.evaluate(verifyResult, {expected, response});
    if (problem) throw new Error(result + " " + problem);
    if (opted) await check("file-" + expected, ".file-direction p");
    if (result !== "changed") continue;
    const toggle = page.locator(".check-toggle");
    if (!(await toggle.innerText()).includes("実行役の報告のみ 1件")) throw new Error("自己申告を検証済みと表示");
    await toggle.click();
    await page.locator('.verification-list [data-outcome="reported"]').waitFor();
    await check("file-report", ".verification-list");
    await button("詳細を閉じる");
    await entry.waitFor();
    await page.locator(".file-notice .link-btn").click();
    await page.locator(".file-notice").waitFor({state:"detached"});
    if (await ids() !== "9,35,18" || await shortcut.count()) throw new Error("通知の既読を本人の確認と混同した");
    await entry.click();
    const warning = await detail.locator("strong").evaluate(node => getComputedStyle(node).color);
    await finishReview(false);
    if (await detail.locator("strong").evaluate(node => getComputedStyle(node).color) === warning)
      throw new Error("確認後も警告を強調したまま");
    if (await page.evaluate(verifyResult, {expected, response})) throw new Error("本人の確認で照合結果を消した");
    await button("詳細を閉じる");
    await page.locator('.bcol-done [data-ticket="18"] .tcard-sub[data-comparison="changed"]').waitFor();
    await check("file-back", '.tcard-sub[data-comparison="changed"]');
    if (await ids() !== "9,35" || await shortcut.count()) throw new Error("確認後の仕事を要対応に残した");
  }

  for (const scenario of ["reread", "stale", "unconfirmed"]) {
    await enterPending(true);
    await leave();
    await trigger("relay-feedback");
    await card.locator(".tcard-sent").waitFor();
    const entry = page.locator('.attention-list [data-ticket="18"]');
    if (scenario === "reread") {
      await page.emulateMedia({ reducedMotion:"no-preference" });
      try {
        const problem = await page.evaluate(verifyHandoff);
        if (problem) throw new Error(problem);
      } finally {
        await page.emulateMedia({ reducedMotion:"reduce" });
      }
    } else await trigger("inventory-" + scenario);
    await entry.waitFor();
    if (await entry.evaluate(el => el.getAnimations({subtree:true}).some(a => a.id === "file-to-review")))
      throw new Error("移動の残留または動きを減らす設定の無視");
    const unresolved = scenario !== "reread";
    if (await ids() !== "9,35,18" || await shortcut.count() ||
        !(await entry.innerText()).includes(unresolved ? "根拠を確認" : "違いを確認"))
      throw new Error("参照元の問題が要対応で一件にまとまらない");
    if (unresolved && (!(await entry.getAttribute("aria-label")).includes("報告の根拠を確認") ||
        await entry.locator("[data-comparison]").getAttribute("data-comparison") !== (scenario === "stale" ? "changed" : "same")))
      throw new Error("カードの読み上げまたは比較対象を取り違えた");
    // 詳細の入場中に動きの設定を切り替えてクリック位置を動かさない。
    if (!unresolved) await page.emulateMedia({reducedMotion:"no-preference"});
    await entry.click();
    await detail.locator(".file-direction p").waitFor();
    const problem = await page.evaluate(verifySource, scenario);
    if (problem) throw new Error(scenario + " " + problem);
    await check("file-" + scenario, ".file-direction p");
    if (!unresolved) {
      await finishReview(true);
      await check("file-reviewed", ".file-outcome [role=status]");
      const current = page.locator('.bcol-done [data-ticket="18"][aria-current=true]');
      const place = await current.boundingBox();
      await page.locator(".bcol-done .more-closed").click();
      await page.locator(".bcol-done [data-ticket]").nth(4).waitFor();
      if (Math.abs((await current.boundingBox()).y - place.y) > 1) throw new Error("完了欄を広げると今の行が動く");
      await current.focus();
      await page.keyboard.press("Home");
      await page.locator('.attention-list [data-ticket="9"]:focus').waitFor();
      await page.keyboard.press("ArrowDown");
      await page.locator('.attention-list [data-ticket="35"]:focus').waitFor();
      await page.keyboard.press("Enter");
      await page.locator('.drawer[aria-label^="#35 "]').waitFor();
      if (await ids() !== "9,35" || await detail.count()) throw new Error("残る要対応に移ると前の照合が残った");
    }
    if (unresolved) {
      if (await page.getByRole("button", {name:"アシスタントに相談", exact:true}).count()) throw new Error("相談先が二重");
      if (scenario === "stale") {
        await button("再確認の依頼を下書き");
        const composer = page.locator(".composer textarea:focus");
        await composer.waitFor();
        await check("file-consult", ".composer textarea:focus");
        if (!(await page.locator(".composer-target").innerText()).includes("#18") ||
            !(await composer.inputValue()).includes("ファイルを変更せず、現在の内容でこの報告を再確認") ||
            await page.locator(".chat-log .msg-user").count()) throw new Error("報告の再確認依頼を別件に送信、または下書きできない");
        await composer.fill("返品を除いて再確認してください");
        await entry.click();
        await button("相談の下書きを開く");
        if (await composer.inputValue() !== "返品を除いて再確認してください") throw new Error("再確認で作成中の文を上書き");
        await entry.click();
      }
      await button("未解決のまま完了に移す");
      await detail.getByText("未解決のまま確認済み", {exact:true}).waitFor();
      if (await page.evaluate(verifySource, scenario)) throw new Error("本人の確認で未解決の問題を消した");
    }
    await button("詳細を閉じる");
  }

  // 見ている指示に対応した結果が今届いたときだけ強調。開き直しと動きの抑制時は静止。
  for (const mode of ["no-preference", "reduce"]) {
    await enterPending(true);
    await trigger("relay-feedback");
    await page.locator(".from-user").filter({hasText:"指示を送信済み"}).waitFor();
    await page.emulateMedia({ reducedMotion:mode });
    try {
      await page.evaluate(() => {
        window.proofAnimations = [];
        const animate = Element.prototype.animate;
        Element.prototype.animate = function (frames, options) {
          if (options?.id === "file-compared") window.proofAnimations.push(this.matches(".file-result strong"));
          return animate.call(this, frames, options);
        };
      });
      await trigger("inventory-same");
      await detail.locator(".file-direction p").waitFor();
      await button("詳細を閉じる");
      await page.locator('.has-composer [data-ticket="18"]').waitFor();
      await ticket(18);
      await detail.locator(".file-direction p").waitFor();
      const seen = await page.evaluate(() => window.proofAnimations);
      if (mode === "reduce" ? seen.length : seen.length !== 1 || !seen[0])
        throw new Error("結果の到着と再表示を区別できない " + mode + " " + seen);
    } finally {
      await page.emulateMedia({ reducedMotion:"reduce" });
    }
  }
}

// 途中でも、読んでいた一枚が上にあり、見えている番号・題名・判断理由をそのまま押せる。
async function verifyHandoff() {
  const from = document.activeElement.getBoundingClientRect();
  const animate = Element.prototype.animate;
  const tracks = [];
  Element.prototype.animate = function (frames, options) {
    const track = animate.call(this, frames, options);
    if (track.id === "file-to-review") {
      track.pause();
      tracks.push(track);
    }
    return track;
  };
  try {
    window.dispatchEvent(new Event("inventory-reread"));
    const find = () => document.querySelector('.attention-list [data-ticket="18"]');
    for (let i=0; !find() && i<30; i++) await new Promise(requestAnimationFrame);
    const card = find();
    if (!card || document.activeElement !== card || !tracks.length) return "読んでいたカードの移動が追えない";
    const see = () => [".tcard-id", ".tcard-title", ".tcard-focus-text"].every(selector => {
      const node = card.querySelector(selector);
      const range = document.createRange();
      range.selectNodeContents(node);
      return [...range.getClientRects()].filter(r => r.width).every(r =>
        [0.1, 0.5, 0.9].every(t => card.contains(document.elementFromPoint(r.x + t*r.width, r.y+r.height/2))));
    });
    let previous = from.left;
    for (const fraction of [0, .17, .26, .4, .6, .8, 1]) {
      for (const a of tracks) a.currentTime = a.effect.getTiming().duration * fraction;
      const rect = card.getBoundingClientRect();
      if (!fraction && (Math.abs(rect.x-from.x)>1 || Math.abs(rect.y-from.y)>1)) return "別の場所から出発";
      if (rect.x > previous+1 || !see()) return "移動中に別のカードの裏に入った " + fraction;
      if (fraction === .26) {
        if (from.left - rect.x < 10 || rect.x < 80) return "出発と到着の間の移動がない";
        const cover = document.createElement("div");
        cover.style.cssText = "position:fixed;inset:0;z-index:99999;background:black";
        document.body.append(cover);
        try { if (see()) return "移動中の件名の消失を見逃した"; } finally { cover.remove(); }
      }
      previous = rect.x;
    }
    if (previous >= 80) return "要対応に到着していない";
  } finally {
    Element.prototype.animate = animate;
    for (const a of tracks) a.finish();
    await new Promise(requestAnimationFrame);
  }
}

function verifySource(scenario) {
  const target = document.querySelector(".file-outcome");
  const title = target.querySelector("strong");
  const basis = target.querySelector(".file-basis");
  const report = document.querySelector(".drawer-focus-text");
  const size = node => parseFloat(getComputedStyle(node).fontSize);
  const row = scenario === "reread" ? "17行目" : "6行目";
  const match = scenario === "reread" ? "実行役が変更後の版を再読（完了時と全文一致）" : "実行役が参照したのは却下時の版（全文一致）";
  const heading = {reread:"編集を却下した後、ファイルが変わりました", stale:"報告の根拠が完了時の内容と違います",
    unconfirmed:"読み直しを確認できません"}[scenario];
  function issue() {
    if (heading !== title.innerText || size(title) <= size(report) ||
        title.getBoundingClientRect().top >= report.getBoundingClientRect().top) return "読み直しの結果より自己申告が優先";
    if (!document.querySelector(".check-toggle")?.innerText.includes("実行役の報告のみ")) return "数値の検証と混同";
    if (target.querySelector(".file-locus .file-caption")?.innerText !== "却下時 → 完了時") return "比較した時点が不明";
    if (scenario === "unconfirmed") {
      if (basis || !target.querySelector(".file-timing")?.innerText.includes("内容が一致")) return "根拠を捏造";
    } else if (basis?.querySelector("b")?.innerText !== row || basis?.lastElementChild?.innerText !== match ||
        target.querySelector(".file-first")?.innerText !== "最初の違いは17行目") return "根拠の行・本文と変更行が混同された";
  }
  if (issue()) return issue();
  if (basis) {
    const location = basis.querySelector("b");
    try {
      location.innerText = scenario === "reread" ? "6行目" : "17行目";
      if (issue() !== "根拠の行・本文と変更行が混同された") return "誤った参照の見逃し";
      location.innerText = row;
      basis.lastElementChild.innerText = "ファイルを再読 · 本文全体は完了報告時と一致";
      if (issue() !== "根拠の行・本文と変更行が混同された") return "どの版を読んだか不明な説明の見逃し";
      basis.lastElementChild.innerText = "本文全体は両時点と一致";
      if (issue() !== "根拠の行・本文と変更行が混同された") return "版の取り違えを見逃した";
    } finally { location.innerText = row; basis.lastElementChild.innerText = match; }
  }
  return issue();
}

function verifyResult({expected, response}) {
  const labels = { same:"却下時と完了報告時の内容が一致", changed:"編集を却下した後、ファイルが変わりました", unknown:"却下後の変更は未確認" };
  const target = document.querySelector(".file-outcome");
  const title = target.querySelector("strong");
  const report = document.querySelector(".drawer-focus-text");
  const size = node => parseFloat(getComputedStyle(node).fontSize);
  const top = node => node.getBoundingClientRect().top;
  function issue() {
    if (target.querySelector(".file-basis")) return "実行役の指定がないのに根拠を表示";
    if (title.innerText !== labels[expected] || target.dataset.comparison !== expected) return "照合結果の取り違え";
    if (target.querySelector("bdi").innerText !== "新刊の在庫.csv" ||
        target.querySelector(".file-direction p").innerText !== response ||
        document.querySelector(".drawer-body").innerText.split(response).length !== 2) return "指示の消失、重複、取り違え";
    const line = target.querySelector(".file-first")?.innerText;
    if (line !== (expected === "changed" ? "最初の違いは17行目" : undefined)) return "無関係な変更行または行番号の欠落";
    if (!report?.innerText.includes("実在庫が3冊少ない")) return "報告がない";
    if (expected === "changed" && (top(title) >= top(report) || size(title) <= size(report))) return "不一致が報告に埋もれる";
    if (expected !== "changed" && top(title) <= top(report)) return "補足が報告を押し下げる";
    if (document.querySelector(".drawer-diff-summary,.from-user") || document.querySelector(".drawer-body").innerText.includes("成功 1件"))
      return "根拠のない差分や成功、重複する指示";
  }
  if (issue()) return issue();
  if (expected !== "same") {
    try {
      title.textContent = labels.same;
      if (issue() !== "照合結果の取り違え") return "一致の誤表示を見逃した";
    } finally { title.textContent = labels[expected]; }
  }
  if (expected === "changed") {
    try {
      title.style.fontSize = size(report) + "px";
      if (issue() !== "不一致が報告に埋もれる") return "不一致の埋没を見逃した";
    } finally { title.style.removeProperty("font-size"); }
  }
  return issue();
}

// 成功した指示だけを一度描き、周囲のカードや作業の焦点を動かさない。
async function watchDispatch() {
  const card = document.querySelector('[data-ticket="18"]');
  const neighbor = document.querySelector('[data-ticket="41"]');
  const point = node => {
    const rect = node.getBoundingClientRect();
    return [rect.left, rect.top];
  };
  const anchors = () => [card.querySelector(".tcard-title"), card.querySelector(".tcard-focus"), neighbor].flatMap(point);
  const before = anchors();
  const icon = point(card.querySelector(".tcard-dispatch svg"));
  function issue(afterReport) {
    if (document.activeElement !== card || document.querySelector(".drawer")) return "本人の入力位置が変わった";
    if (anchors().some((n, i) => Math.abs(n - before[i]) > 1)) return "送信表示で仕事の位置が変わった";
    const status = card.querySelector(".tcard-dispatch");
    if (afterReport) {
      if (!status?.matches(".tcard-sent[data-reported]") || status.innerText !== "指示を送信済み")
        return "離席中の送信を看板で確認できない";
      const focus = card.querySelector(".tcard-focus-text");
      if (parseFloat(getComputedStyle(focus).fontSize) <= parseFloat(getComputedStyle(status).fontSize) ||
          getComputedStyle(status).color !== getComputedStyle(card.querySelector(".tcard-id")).color ||
          status.getAnimations({subtree:true}).length) return "報告後も送信を強調している";
    } else if (status?.hasAttribute("data-reported")) return "進捗報告前に送信の強調が消えた";
    if (status?.innerText !== "指示を送信済み" || document.querySelectorAll(".tcard-dispatch").length !== 1)
      return "送信と反映を混同";
    if (point(status.querySelector("svg")).some((n,i) => Math.abs(n - icon[i]) > 1)) return "待機表示と送信印の位置が違う";
  }
  const path = await new Promise(resolve => {
    const timeout = setTimeout(() => { observer.disconnect(); resolve(null); }, 3000);
    const observer = new MutationObserver(() => {
      const tick = card.querySelector(".tcard-sent path");
      if (!tick) return;
      observer.disconnect();
      clearTimeout(timeout);
      resolve(tick);
    });
    observer.observe(card, {childList:true, subtree:true});
    window.dispatchEvent(new Event("relay-feedback"));
  });
  if (!path) return "看板を開いたままでは送信が分からない";
  const animation = path.getAnimations().filter(a => a.id === "feedback-dispatched");
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) {
    if (animation.length) return "動きを抑える設定を無視";
    window.checkReported = () => issue(true);
    return issue(false);
  }
  if (animation.length !== 1) return "待っていた指示の送信を追えない";
  const motion = animation[0];
  motion.pause();
  motion.currentTime = motion.effect.getComputedTiming().duration / 2;
  const ink = parseFloat(getComputedStyle(path).strokeDashoffset);
  if (!(ink > 0 && ink < 1)) return "送信印の途中の描画がない";
  const mid = issue(false);
  motion.finish();
  if (mid) return mid;
  const label = path.closest(".tcard-dispatch").lastChild;
  const text = label.textContent;
  try {
    label.textContent = "反映済み";
    if (issue(false) !== "送信と反映を混同") return "根拠のない反映を見逃した";
    label.textContent = text;
    neighbor.style.translate = "0 -26px";
    if (issue(false) !== "送信表示で仕事の位置が変わった") return "隣のカードの移動を見逃した";
  } finally {
    label.textContent = text;
    neighbor.style.removeProperty("translate");
  }
  window.checkReported = () => issue(true);
  return issue(false);
}
