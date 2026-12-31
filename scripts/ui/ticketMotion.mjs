// 実際の予約ボタンから始める。検査の時計を止め、位置と文字を同じ時点で比較する。
export async function checkTicketMotion(page, open) {
  await page.emulateMedia({reducedMotion:"no-preference"});
  try {
    await open("shared-reset");
    await page.locator('.resume-row input[value="19"]').uncheck();
    // 通知を片付けず、そのまま予約しても、別件の質問と通知の位置を守る。
    const notices = page.getByRole("button",{name:"状態の通知 4件"});
    const notice = await notices.boundingBox();
    await page.evaluate(() => {
      const card = id => document.querySelector('[data-ticket="' + id + '"]');
      const ids = [13,18];
      const before = [...ids,19].map(id => {
        const row = card(id), name = row.querySelector(".num + span").getBoundingClientRect();
        return {x:row.getBoundingClientRect().left, nameX:name.left, y:name.top + name.height/2};
      });
      const question = card(9).getBoundingClientRect();
      const change = new Promise(resolve => {
        const observer = new MutationObserver(() => {
          if (!ids.every(id => card(id)?.closest(".bcol-running"))) return;
          observer.disconnect();
          const animations = [...ids,19].map(id => card(id).getAnimations({subtree:true}));
          for (const a of animations.flat()) a.pause();
          resolve(animations);
        });
        observer.observe(document.querySelector(".board-content"), {childList:true, subtree:true});
        setTimeout(() => { observer.disconnect(); resolve(null); }, 2400);
      });
      window.boardTransfer = {change, before, question};
    });
    await page.locator(".resume-submit button").click();
    const observed = await page.evaluate(async () => {
      const {change, before, question} = window.boardTransfer;
      delete window.boardTransfer;
      const card = id => document.querySelector('[data-ticket="' + id + '"]');
      const ids = [13,18];
      const groups = await change;
      if (!groups) throw new Error("再開予定に届かない");
      const duration = groups.map(group => Math.max(0, ...group.map(a => a.effect.getComputedTiming().endTime)));
      const frames = [];
      const read = id => {
        const row = card(id);
        const box = row.getBoundingClientRect();
        const title = row.querySelector(".tcard-title");
        const label = row.querySelector(".tcard-id");
        const textRect = el => {
          const range = new Range();
          range.selectNodeContents(el);
          return range.getBoundingClientRect();
        };
        const visible = el => {
          const rect = textRect(el);
          return Number(getComputedStyle(el).opacity) > .7 && rect.width > 0 &&
            [2,rect.width/2,rect.width-2].every(dx => el.contains(document.elementFromPoint(rect.left+dx,rect.top+rect.height/2)));
        };
        const rect = textRect(title);
        const desc = row.querySelector(".tcard-focus");
        return {
          x:box.left, y:rect.top + rect.height/2, nameX:rect.left, title:title.textContent,
          visible: title.innerText === title.textContent && Number(getComputedStyle(row).opacity) > .7 &&
            label.textContent === "#"+id && visible(title) && visible(label),
          detail: Number(getComputedStyle(desc).opacity) > .2,
        };
      };
      const end = Math.max(...duration);
      for (let tick = 0; tick <= 24; tick++) {
        for (const a of groups.flat()) a.currentTime = end*tick/24;
        const q = card(9).getBoundingClientRect();
        if (Math.abs(q.left-question.left) > 1 || Math.abs(q.top-question.top) > 1)
          throw new Error("別件の質問が予約に引きずられた");
        frames.push([...ids,19].map(read));
      }
      for (const a of groups.flat()) a.finish();
      return {before,frames};
    });
    verifyTravel(observed);
    const after = await notices.boundingBox();
    const {calls,notices:read} = await page.evaluate(() => window.reservationActions);
    const remaining = await page.locator(".attention-list [data-ticket]").evaluateAll(nodes => nodes.map(n => n.dataset.ticket));
    if (!notice || !after || Math.abs(notice.x-after.x)>1 || Math.abs(notice.y-after.y)>1 || read.length)
      throw new Error("予約だけで通知が移動、消失、または既読になった");
    if (remaining.join() !== "9,19" || calls.length !== 1 || calls[0].method !== "scheduleResumesOnce" ||
        calls[0].args[0].map(item => item.taskId).join() !== "13,18")
      throw new Error("選んでいない仕事まで動いた");
    // 到着先が光るだけ、別件の文字、列の境界で消える動きはどれも不合格。
    for (const [label, mutate] of [
      ["移動元", m => { m.frames = m.frames.map(() => m.frames.at(-1)); }],
      ["件名", m => { for (const row of m.frames) row[0].title = "別の仕事"; }],
      ["途中", m => { for (const row of m.frames.slice(1,-1)) row[1].visible = false; }],
      ["一括", m => { m.frames[8][1] = m.frames[0][1]; }],
      ["再開条件", m => { for (const row of m.frames) row[0].detail = true; }],
      ["選択外", m => { m.frames[4][2].nameX += 260; }],
    ]) {
      const broken = structuredClone(observed);
      mutate(broken);
      try { verifyTravel(broken); }
      catch (error) { if (error.message.includes(label)) continue; throw error; }
      throw new Error("移動を検査できていない " + label);
    }
  } finally { await page.emulateMedia({reducedMotion:"reduce"}); }
}

function verifyTravel({before, frames}) {
  for (const [index,title] of ["週次レポートの下書き","返品分の在庫を照合"].entries()) {
    const points = frames.map(row => row[index]);
    const start = before[index], finish = points.at(-1);
    const dx = finish.x - start.x;
    if (points.some(p => p.title !== title)) throw new Error("移動中の件名が違う " + title);
    if (dx <= 0 || Math.abs(points[0].nameX - start.nameX) > 2 || Math.abs(points[0].y - start.y) > 2)
      throw new Error("移動元から追えない " + title + " " + JSON.stringify([start,points[0],finish]));
    const middle = points.filter(p => p.x > start.x + dx*.2 && p.x < start.x + dx*.8 && p.visible);
    if (middle.length < 2 || !finish.visible || !middle.some(p => Math.abs(p.x-middle[0].x) > dx*.15))
      throw new Error("途中で仕事を追えない " + title);
  }
  // 二件を一度に任せた手応え。片方が遅れて出たり、別の仕事まで同行して見えたりしない。
  const distance = frames.at(-1)[0].x - frames[0][0].x;
  for (const [a,b,stay] of frames) {
    if (Math.abs(a.x-b.x)>2 || b.y-a.y<27) throw new Error("一括の二件が離れたか重なった");
    if (!a.visible || !b.visible) throw new Error("途中で番号か件名が隠れた");
    if (!stay.visible || stay.title !== "出荷済みの注文を集計" || stay.nameX > before[2].nameX + 2)
      throw new Error("選択外の仕事が一緒に動いたか消えた");
    if ((a.x-frames[0][0].x)/distance < .65 && (a.detail || b.detail))
      throw new Error("移動先が分かる前に再開条件が競合");
  }
  if (frames.at(-1).some(p => !p.detail)) throw new Error("到着しても再開条件が読めない");
}

// 行が移動中でも、選択中の一件をすぐ開ける。開いた人の視線を別の方向へ引かない。
export async function checkTransferToDetail(page, open, single) {
  await page.emulateMedia({reducedMotion:"no-preference"});
  try {
    await open("shared-reset");
    if (single) await page.locator('.resume-row input[value="18"]').uncheck();
    await page.locator('.resume-row input[value="19"]').uncheck();
    await page.evaluate(() => {
      const board = document.querySelector(".board");
      const observer = new MutationObserver(() => {
        const selected = board.querySelector('.bcol-running [data-ticket="13"]:focus');
        if (!selected) return;
        observer.disconnect();
        const list = board.getAnimations({subtree:true}).filter(a => a.id === "resume-from-list");
        const midway = Math.max(...list.map(a => a.effect.getComputedTiming().endTime)) * .3;
        for (const a of list) { a.pause(); a.currentTime = midway; }
      });
      observer.observe(board,{subtree:true,childList:true});
    });
    await page.locator(".resume-submit button").click();
    const source = page.locator('.bcol-running [data-ticket="13"]');
    if (!await source.evaluate(el => el.getBoundingClientRect().left < el.closest(".bcol").getBoundingClientRect().left-16))
      throw new Error("移動の途中で開く条件が成立しなかった");
    if (single) {
      const intact = await page.evaluate(() => {
        const list = document.querySelector(".board").getAnimations({subtree:true}).filter(a => a.id === "resume-from-list");
        const end = Math.max(...list.map(a => a.effect.getComputedTiming().endTime));
        for (const t of [0,.1,.2,.3]) {
          for (const a of list) a.currentTime = t*end;
          for (const id of [18,19]) {
            const row = document.querySelector('.resume-row [data-ticket="'+id+'"]');
            const name = row.querySelector(".num+span");
            const rect = name.getBoundingClientRect();
            if (!name.contains(document.elementFromPoint(rect.left+5,rect.top+rect.height/2))) return false;
          }
        }
        return true;
      });
      if (!intact) throw new Error("一件だけ予約すると別の行の文字が隠れた");
    }
    await page.keyboard.press("Enter");
    await page.locator('.drawer[aria-label^="#13 "]').waitFor();
    const issues = await page.evaluate(() => {
      const board = document.querySelector(".board");
      const drawer = document.querySelector(".drawer");
      const issues = [];
      if (board.querySelector("[data-arriving]") ||
          board.getAnimations({subtree:true}).some(a => a.id === "resume-from-list")) issues.push("前の動きが残った");
      for (const node of [board.querySelector('[aria-current=true] .tcard-title'), drawer.querySelector(".drawer-status"),
        drawer.querySelector(".drawer-focus-text"), drawer.querySelector(".resume-reservation")]) {
        if (node.getAnimations().some(a => a.effect.getKeyframes().some(k =>
          k.transform || k.translate || Number(k.opacity)<.95))) issues.push(node.className+" が別方向に動くか消える");
      }
      return issues;
    });
    if (issues.length) throw new Error(issues.join(" / "));
    await page.keyboard.press("Escape");
    await page.locator('.bcol-running [data-ticket="13"]:focus').waitFor();
    if ((await page.evaluate(() => window.reservationActions.calls)).length !== 1)
      throw new Error("移動中に開くと予約が重複");
  } finally { await page.emulateMedia({reducedMotion:"reduce"}); }
}
