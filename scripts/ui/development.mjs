import { inspect } from "./inspect.mjs";

// 下の仕事が一部だけ見える場合も、文字の途中で切らずに最後まで読めること。
export async function checkDevelopmentEdges(page) {
  const original = page.viewportSize();
  if (original.width !== 900) return;
  const frame = page.locator("[data-view=dev] .board");
  const scroll = fraction => frame.evaluate(async (el, value) => {
    el.scrollTop = (el.scrollHeight - el.clientHeight) * value;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  }, fraction);
  try {
    for (const height of [560, 571, 585, 608]) {
      await page.setViewportSize({...original, height});
      for (const fraction of [0, 0.3, 0.65, 1]) {
        await scroll(fraction);
        const errors = (await page.evaluate(inspect)).filter(s => s.startsWith("開発一覧"));
        if (errors.length) throw new Error([height, fraction, ...errors].join(" "));
      }
      await page.locator("#dev-finding-9").evaluate(async node => {
        const ratio = await new Promise(resolve => {
          const observer = new IntersectionObserver(([entry]) => {
            observer.disconnect();
            resolve(entry.intersectionRatio);
          });
          observer.observe(node);
        });
        if (ratio < 0.999 || !node.checkVisibility({opacityProperty:true, visibilityProperty:true}))
          throw new Error("スクロールしても次の仕事の理由を最後まで読めない");
      });
    }
  } finally {
    await page.setViewportSize(original);
    await scroll(0);
  }
}

// 書店の二つの仕事。件数や段階、今回の根拠の期待値を画面や製品の判定処理から作らない。
export async function checkDevelopment(page, scene) {
  await page.locator(".dev").evaluate((view, state) => {
    const one = (root, selector) => {
      const found = root.querySelectorAll(selector);
      if (found.length !== 1) throw new Error(`開発 ${state} ${selector} が ${found.length} 件`);
      return found[0];
    };
    const row = id => one(view, `.dev-row-main[data-ticket="${id}"]`).closest(".dev-row");
    const expectText = (root, selector, value, prefix = "") => {
      const node = one(root, selector);
      const text = node.innerText.trim();
      if (!text.startsWith(prefix) || text.slice(prefix.length).trim() !== value)
        throw new Error(`${selector} の内容が違う「${text}」`);
      const box = node.getBoundingClientRect();
      if (!node.checkVisibility({opacityProperty:true, visibilityProperty:true}) ||
          !box.width || !box.height || box.top < 0 || box.left < 0 || box.right > innerWidth || box.bottom > innerHeight ||
          !node.contains(document.elementFromPoint(box.x + box.width/2, box.y + box.height/2))) {
        throw new Error(`開発 ${state} で「${value}」を最初に読めない`);
      }
    };
    const selected = '.dev-cell[aria-expanded="true"] .dev-cell-label';
    function validate() {
      const task = row(12);
      expectText(task, ".dev-row-id", "#12");
      expectText(task, ".dev-row-title", "PR #482 のレビュー指摘に対応");
      expectText(task, ".dev-evidence strong", "QA");
      expectText(task, ".dev-evidence", "e2e (chromium) が 1件 fail", "QA");
      expectText(task, ".dev-cell-ng .dev-cell-label", "QA");
      expectText(task, ".dev-cell-ng .dev-cell-text", "0/2");
      if (state === "dev") {
        const other = row(9);
        expectText(other, ".dev-row-id", "#9");
        expectText(other, ".dev-row-title", "依存ライブラリの更新");
        expectText(other, ".dev-evidence strong", "詳細要件");
        expectText(other, ".dev-evidence", "メジャー更新 2件は破壊的変更を含む", "詳細要件");
        expectText(other, ".dev-cell-human .dev-cell-label", "詳細要件");
        expectText(other, ".dev-cell-human .dev-cell-text", "0/1");
        if (view.querySelector(".dev-row-detail")) throw new Error("開発の一覧で条件が展開済み");
        return;
      }
      const detail = one(view, ".dev-row-detail");
      if (!task.contains(detail) || one(detail, ".ckp").getAttribute("aria-label") !== "#12 の受け入れ要件")
        throw new Error("別の仕事の段階を展開");
      expectText(task, selected, state === "criteria" ? "QA" : "要求整理");
      expectText(detail, ".ckp-headline span", "今の段階: QA（4/6 段階が済み）");
      const stage = one(detail, ".ckp-stage");
      if (state === "criteria") {
        expectText(detail, ".ckp-headline strong", "要修正が 1 項目あります");
        const failed = one(stage, ".ck-item-ng details[open]");
        expectText(failed, ".ck-item-title", "CI が全て通っている");
        expectText(failed, ".ck-fix", "e2e の待ち時間の指定を直して push し、CI を待つ");
        expectText(failed, ".ck-fix + dt + .ck-how", "gh pr checks 482 を実行");
        expectText(failed, ".ck-how:last-child", "gh pr checks の結果");
        expectText(stage, ".ck-item-pending .ck-item-title", "完了条件を動作確認で確かめた");
        expectText(stage, ".ck-item-pending .ck-item-line", "まだ確かめていません");
      } else if (state === "other-stage") {
        expectText(detail, ".ckp-headline strong", "要求整理 · 済み");
        expectText(stage, ".ck-item-ok .ck-item-title", "アウトカムが一文で書かれている");
        expectText(stage, ".ck-item-ok .ck-item-line", "レビュー指摘の3件を直し、指摘した人が再確認できる状態にする");
        if (stage.querySelector(".ck-item-ng,.ck-item-pending")) throw new Error("別段階の要件が残っている");
      } else throw new Error("開発の未定義の状態 " + state);
    }

    validate();
    // 同じ描画のまま別件の根拠や無関係な段階にすり替える。意図した失敗以外は通さない。
    const reject = (selector, mutate, restore) => {
      try {
        mutate();
        validate();
      } catch (error) {
        if (!error.message.startsWith(selector + " の内容が違う")) throw error;
        return;
      } finally {
        restore();
      }
      throw new Error("開発の取り違えを見逃した " + selector);
    };
    const corrupt = (selector, replacement) => {
      const target = one(row(12), selector).lastChild;
      if (target?.nodeType !== Node.TEXT_NODE) throw new Error("破壊例の対象がない " + selector);
      const original = target.data;
      reject(selector, () => { target.data = replacement; }, () => { target.data = original; });
    };
    if (state === "dev") {
      corrupt(".dev-row-title", "依存ライブラリの更新");
      corrupt(".dev-evidence", "メジャー更新 2件は破壊的変更を含む");
    } else if (state === "criteria") {
      const qa = one(row(12), ".dev-cell-ng");
      const first = one(row(12), ".dev-steps li:first-child .dev-cell");
      const select = (from, to) => {
        from.setAttribute("aria-expanded", "false");
        to.setAttribute("aria-expanded", "true");
      };
      reject(selected, () => select(qa, first), () => select(first, qa));
    } else {
      corrupt(".ck-item-ok .ck-item-line", "脆弱性の警告が出ている依存 4件を解消する");
    }
  }, scene);
}
