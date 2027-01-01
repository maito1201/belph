// 同じ実行を図とログで追えること。縮小したリストやツールチップだけでは代用しない。
export async function checkEngine(page) {
  const canvas = page.locator(".wf-canvas");
  await canvas.evaluate(root => {
    const node = id => root.querySelector(`[data-node-id="${id}"]`);
    const active = node("execute");
    const visible = el => el?.checkVisibility({opacityProperty:true, visibilityProperty:true}) &&
      el.getBoundingClientRect().width > 0;
    function problem() {
      if (!visible(node("every_5min").querySelector(".wf-chip")) ||
          !visible(node("every_5min").querySelector(".wf-clock"))) return "起点と次回までの表示がない";
      const summary = node("collect").querySelector(".wf-node-sub span");
      if (!visible(summary) || !summary.innerText.includes("5ノード") || !summary.innerText.includes("起点2"))
        return "内部の工程数と起点が読めない";
      const ports = [...node("collect").querySelectorAll(".wf-port-in-label,.wf-port-out-label")];
      if (ports.length !== 3 || !ports.every(visible) || !ports.some(p => p.innerText.includes("GitHub")))
        return "端子の内容が読めない";
      const current = active.querySelector(".wf-doing");
      if (!visible(current) || !current.innerText.includes("注文確認メールの文面を直す") ||
          !active.querySelector(".wf-log-link")?.innerText.includes("#30") ||
          !document.querySelector(".rl-item.is-running .rl-row")?.innerText.includes("#30"))
        return "図とログで実行中の仕事を対応づけられない";
    }
    const initial = problem();
    if (initial) throw new Error(initial);
    for (const [el, reason] of [
      [node("collect").querySelector(".wf-port-in-label"), "端子の内容が読めない"],
      [active.querySelector(".wf-doing"), "図とログで実行中の仕事を対応づけられない"],
    ]) {
      const old = el.style.display;
      try {
        el.style.display = "none";
        if (problem() !== reason) throw new Error("表示の欠落を見逃した " + reason);
      } finally { el.style.display = old; }
    }
  });

  const effects = async () => page.evaluate(() => {
    const active = document.querySelector(".wf-node.is-running");
    const sample = () => [
      getComputedStyle(active, "::before").backgroundImage,
      getComputedStyle(active, "::after").opacity,
      getComputedStyle(active.querySelector(".wf-doing")).backgroundPosition,
      getComputedStyle(document.querySelector(".rl-item.is-running .rl-orb"), "::after").transform,
      getComputedStyle(document.querySelector(".rl-item.is-running .rl-text")).backgroundPosition,
    ];
    // 同一フレームで二つの時点を描画する。名前が合っても静止している効果を検出する。
    const animations = document.getAnimations().filter(a => a.effect.getTiming().iterations === Infinity);
    function at(time) {
      for (const a of animations) a.currentTime = time;
      return sample();
    }
    const first = at(100);
    const second = at(900);
    return first.map((v,i) => second[i] !== v);
  });
  if ((await effects()).some(Boolean)) throw new Error("動きを減らす設定でも演出が動いた");
  try {
    await page.emulateMedia({reducedMotion:"no-preference"});
    if (!(await effects()).every(Boolean)) throw new Error("枠・光彩・作業文・ログの波紋または光沢が静止した");
    const stop = await page.addStyleTag({content:".wf-node.is-running::before { animation: none !important; }"});
    try {
      if ((await effects())[0]) throw new Error("枠の停止を見逃した");
    } finally { await stop.evaluate(el => el.remove()); }
  } finally { await page.emulateMedia({reducedMotion:"reduce"}); }
}

// 実画面のホイール経路で、キャンバスの変換以外が変わらないことを確かめる。
export async function checkNodeZoom(page) {
  await page.locator(".wf-area").evaluate(async area => {
    const canvas = area.querySelector(".wf-canvas");
    const scale = () => new DOMMatrix(getComputedStyle(canvas).transform).a;
    const initial = scale();
    const bounds = area.getBoundingClientRect();
    const snapshot = () => JSON.stringify([...canvas.querySelectorAll(
      ".wf-node,.wf-node-title,.wf-chip,.wf-kind,.wf-live,.wf-node-sub > span,.wf-enter,.wf-port-in-label,.wf-port-out-label,.wf-edge-label"
    )].map(el => [
      el.closest(".wf-node")?.dataset.nodeId, el.getAttribute("class"),
      el.matches(".wf-node") ? "" : el.textContent.trim().replace(/次まで \d+:\d+/, "次まで"),
      el.checkVisibility({opacityProperty:true, visibilityProperty:true}) && el.getBoundingClientRect().width > 0,
      getComputedStyle(el).fontSize, el.offsetLeft, el.offsetTop, el.offsetWidth, el.offsetHeight, el.scrollHeight,
    ]));
    const original = snapshot();
    const verify = () => {
      if (snapshot() !== original) throw new Error("ズームで工程名・状態・説明・端子・操作または配置が変化した");
    };
    const wheel = async deltaY => {
      area.dispatchEvent(new WheelEvent("wheel", {
        ctrlKey: true, deltaY, bubbles: true, cancelable: true,
        clientX: bounds.x + bounds.width / 2, clientY: bounds.y + bounds.height / 2,
      }));
      await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
      verify();
    };
    await wheel(45);
    await wheel(120);
    if (Math.abs(scale() - 0.25) > 0.001) throw new Error("最小倍率に到達しない");
    for (const [selector, change] of [[".wf-node-head", "display:none"], [".wf-node-title", "font-size:1px"]]) {
      const el = canvas.querySelector(selector);
      const style = el.style.cssText;
      el.style.cssText = change;
      try {
        if (snapshot() === original) throw new Error("縮小時の情報欠落を見逃した " + selector);
      } finally {
        el.style.cssText = style;
      }
      verify();
    }
    // 縦の余白を詰めた図でも、ドラッグ中の線は現在見えている端子から伸びる。
    const port = canvas.querySelector('[data-node-id="waiting"] .wf-port-out');
    if (port) {
      const r = port.getBoundingClientRect();
      port.dispatchEvent(new PointerEvent("pointerdown", { bubbles:true, clientX:r.x, clientY:r.y }));
      try {
        await new Promise(done => requestAnimationFrame(done));
        const line = canvas.querySelector(".wf-edge-draft");
        const start = line.getPointAtLength(0).matrixTransform(line.getScreenCTM());
        if (Math.hypot(start.x - r.x - r.width / 2, start.y - r.y - r.height / 2) > 1)
          throw new Error("縮小した図で接続線が端子から外れた");
      } finally {
        window.dispatchEvent(new PointerEvent("pointerup", {clientX:-1, clientY:-1}));
      }
    }
    await wheel(-120);
    await wheel(-120);
    if (Math.abs(scale() - 2) > 0.001) throw new Error("最大倍率に到達しない");
    await wheel(100 * Math.log(scale() / initial));
    if (Math.abs(scale() - initial) > 0.001) throw new Error("元の倍率に戻れない");
  });
}
