// 状態を開く操作と、そこで読めるべき情報。必須要素が消えた画面は失敗にする。
export async function visit(group, {page, open, check}) {
  const click = selector => page.locator(selector).first().click();
  const button = name => page.getByRole("button", { name, exact:true }).first().click();
  const ticket = id => click('[data-ticket="' + id + '"]');
  if (group === "mini") {
    for (const scene of ["mini-approval", "mini-question", "mini-idle"]) {
      await open(scene);
      await check(scene, ".mini-bubble:not(.mini-bubble--loading)");
      if (scene === "mini-approval") {
        await click(".mini-approval__detail summary");
        await check("mini-command", ".mini-approval__detail pre");
        await click(".mini-approval__detail summary");
        await button("理由を添える");
        await check("mini-reject", ".mini-approval__reason");
      }
    }
  }
  if (group === "board") {
    await open();
    await check("board", ".attention-list .tcard-answer");
    await ticket(13);
    await check("running", ".drawer-focus-text");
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
    await click(".drawer .appr-detail summary");
    await check("command", ".drawer .appr-detail[open]");
    await click(".drawer .appr-detail summary");
    await click(".drawer-diff-summary");
    await check("changes", ".diff-files");
    await button("差分を閉じる");
    await click(".drawer .appr-actions .btn-primary");
    await click(".drawer-diff-summary");
    await click(".diff-line-add .diff-ask");
    await check("line-question", ".step-target");
    await button("詳細を閉じる");
    await ticket(35);
    await check("review", ".review-decision");
    await button("マージ可と判定…");
    await check("confirm", ".manual-review");
    await open("long");
    await check("long-board", ".attention-list .tcard-answer");
    await ticket(9);
    await check("long-question", ".drawer-focus-text");
    await click(".decision-choice");
    await check("long-answer", ".reply-actions button");
    await button("詳細を閉じる");
    await ticket(12);
    await check("long-approval", ".drawer .appr-actions");
    await open("empty");
    await check("empty", ".board-empty");
  }
  if (group === "details") {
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
    await button("取り消す");
    await page.locator(".brief-pending").waitFor({state:"detached"});
    await open("updates");
    await click(".board-updates summary");
    await check("updates", ".update-row");
    await ticket(13);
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
    await click(".drawer-plan-head button");
    await check("plan",".drawer .prc-head");
  }
  if (group === "work") {
    await open();
    await button("開発");
    await check("dev", ".dev-row-main");
    await click(".dev-row-main[aria-expanded=false]");
    await check("criteria", ".dev-row-detail");
    if (await page.locator(".dev-row-detail .ckp-stage").count() !== 1) throw new Error("別段階の情報が混在");
    await page.locator(".dev-cell:not(:disabled)").first().click();
    await check("other-stage",".ckp-stage .ck-item-title");
    await click(".dev .prv-toolbar button");
    await check("phases", ".phr-tabs [aria-selected=true]");
    await button("PR");
    await check("pr", ".prv-detail-title");
    await page.locator(".prv-row-main").nth(1).click();
    await check("pr-human",".prv-detail-title");
    await click(".prv-toolbar button");
    await check("checklist", ".phr-tabs [aria-selected=true]");
  }
  if (group === "automation") {
    await open("flow");
    await button("オートメーション");
    await check("workflow", ".wf-node-title");
    await button("ノードを追加");
    await check("add-node", ".wf-menu-item");
    await button("ノードを追加");
    await button("この図について");
    await check("help", ".wf-inspector");
    await button("パネルを閉じる");
    await click(".wf-node-title");
    await check("inspector", ".wf-inspector");
    if (await page.locator(".rl-toggle[aria-expanded=false]").count()) await click(".rl-toggle");
    await click(".rl-row");
    await check("log", ".rl-detail");
    await button("パネルを閉じる");
    await button("収集の中を開く");
    await check("collect",".wf-crumb.is-here");
    await page.getByRole("button", {name:/^(全体を表示|原寸で表示)$/}).click();
    await check("collect-full",".wf-crumb.is-here");
    for (const [label, name] of [["整理","organize"],["遂行","execute"]]) {
      await click("button.wf-crumb");
      await button(label+"の中を開く");
      await check(name,".wf-crumb.is-here");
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
    await button("実績を閉じる");
    await button("設定");
    await check("settings", ".settings-provider");
    await click(".pstack-details summary");
    await check("pstack", ".pstack-details[open] summary");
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
    await check("customize", ".ob-four-open");
    for (const [i,name] of ["profile","policy","edit-flow","edit-phases"].entries()) {
      if (i) {
        await open();
        await button("設定");
        await button("設定する");
      }
      await page.locator(".ob-four-open").nth(i).click();
      await check(name, [".ob-hand textarea", ".ob-hand textarea", ".ob-hand .wf-node-title", ".ob-hand .prc-head"][i]);
    }
  }
  if (group === "setup") {
    for (let i = 0; i <= 4; i++) {
      await open("setup" + i);
      await check("setup-" + i, i === 3 ? ".ob-scene .wf-node-title" : ".ob-actions .btn-primary");
    }
    for (const [i, prefix] of ["次へ","次へ","特にありません","特にありません","これでいい","ボードを使い始める"].entries()) {
      await page.getByRole("button", {name:new RegExp("^"+prefix)}).first().click();
      await check("setup-finish-" + i,i === 5 ? ".composer textarea" : ".ob-actions button:visible");
    }
  }
}
