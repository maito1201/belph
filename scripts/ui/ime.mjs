// 変換中の背景はブラウザーが描く。CSS の指定色だけでは白い文字が埋もれても検出できない。
async function inkContrast(encoded) {
  const image = new Image();
  image.src = "data:image/png;base64," + encoded;
  await image.decode();
  const {width, height} = image;
  const ctx = new OffscreenCanvas(width, height).getContext("2d");
  ctx.drawImage(image, 0, 0);
  const pixels = ctx.getImageData(0, 0, width, height).data;
  function linear(channel) {
    const c = channel / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  }
  const light = [];
  for (let i = 0; i < pixels.length; i += 4) {
    light.push(0.2126 * linear(pixels[i]) + 0.7152 * linear(pixels[i+1]) + 0.0722 * linear(pixels[i+2]));
  }
  // 単独のカーソルや少数の外れ値を文字と数えない。
  light.sort((a,b) => a-b);
  return (light[Math.floor(light.length * 0.95)] + 0.05) / (light[Math.floor(light.length * 0.05)] + 0.05);
}

// 別タブを前面に出すと Chromium が変換を確定する。タブの開閉と変換操作だけを直列にする。
let focus = Promise.resolve();
export function withBrowserFocus(run) {
  const next = focus.then(run);
  focus = next.then(() => {}, () => {});
  return next;
}

export function checkComposition(page, field, check, options) {
  return withBrowserFocus(() => compose(page, field, check, options));
}

async function compose(page, field, check, {
  scene = "read-composing", selector = ".appr-reason", submitted = ".appr-actions .btn-primary",
  draft = "返品分は集計表で確認",
} = {}) {
  const cdp = await page.context().newCDPSession(page);
  const message = draft + "してください。";
  try {
    await page.bringToFront();
    await field.focus();
    await field.evaluate(el => {
      el.addEventListener("keydown", function enter(event) {
        if (event.key !== "Enter") return;
        el.removeEventListener("keydown", enter);
        el.dataset.compositionKey = event.isComposing && event.ctrlKey ? "composing" : "confirmed";
      }, true);
    });
    await cdp.send("Input.imeSetComposition", { text:draft, selectionStart:draft.length, selectionEnd:draft.length });
    await page.evaluate(() => document.fonts.ready);
    if (await field.inputValue() !== draft) throw new Error("変換中の文字列が消失");
    // 全角10文字の中央8文字。下線や選択の端、入力欄の枠は含めない。
    const clip = await field.evaluate(n => {
      const rect = n.getBoundingClientRect(), s = getComputedStyle(n);
      const em = parseFloat(s.fontSize);
      return {
        x: Math.round(rect.left + n.clientLeft + parseFloat(s.paddingLeft) + em),
        y: Math.round(rect.top + n.clientTop + parseFloat(s.paddingTop) + (parseFloat(s.lineHeight) - em) / 2),
        width: Math.floor(em * 8), height: Math.floor(em),
      };
    });
    const png = await page.screenshot({ clip, caret:"hide" });
    const ratio = await page.evaluate(inkContrast,png.toString("base64"));
    if (!(ratio >= 4.5)) throw new Error("変換中の文字の明暗差不足 " + ratio.toFixed(2));
    await check(scene, selector);
    await page.keyboard.press("Control+Enter");
    const duringComposition = await field.evaluate(el => {
      const result = el.dataset.compositionKey;
      delete el.dataset.compositionKey;
      return result === "composing";
    });
    if (!duringComposition) throw new Error("Ctrl+Enter より前に変換が終了したか、入力欄が失われた");
    if (await field.inputValue() !== draft || await page.locator(submitted).count()) {
      throw new Error("変換中に送信または許可");
    }
    await cdp.send("Input.insertText",{text:message});
    if (await field.inputValue() !== message) throw new Error("日本語の確定時に入力が欠落または重複");
  } finally {
    await cdp.detach();
  }
}
