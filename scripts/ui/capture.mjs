import assert from "node:assert/strict";

// DOM が正常でも、保存する PNG が画面の一部分をタイル状に繰り返すことがある。
// ブラウザーの PNG デコーダーで撮影済みのバイト列を展開し、画素を直接照合する。
async function inspectPng(base64) {
  const image = new Image();
  image.src = "data:image/png;base64," + base64;
  try { await image.decode(); }
  catch { return "撮影した PNG を読み取れない"; }
  const { width, height } = image;
  const ctx = new OffscreenCanvas(width, height).getContext("2d");
  ctx.drawImage(image, 0, 0);
  const pixels = new Uint32Array(ctx.getImageData(0, 0, width, height).data.buffer);

  // 1 列（または 1 行）を 1 文字として最長の共通接頭辞・接尾辞を求める。
  // KMP の接頭辞表を使い、最後のタイルが途中で切れた画像も線形時間で調べる。
  function period(length, stride, across, step) {
    function equal(a, b) {
      for (let offset = 0; offset < across * step; offset += step) {
        if (pixels[a * stride + offset] !== pixels[b * stride + offset]) return false;
      }
      return true;
    }
    const prefix = new Uint32Array(length);
    for (let i = 1, j = 0; i < length; i++) {
      while (j && !equal(i, j)) j = prefix[j - 1];
      if (equal(i, j)) j++;
      prefix[i] = j;
    }
    return length - prefix[length - 1];
  }
  // 両方向とも画面の 1/4 以上が完全一致する場合だけを対象にする。
  // 単色や罫線、薄い背景模様を画面の反復と取り違えない。
  const w = period(width, 1, height, width);
  if (w === 1 || w > width * 0.75) return null;
  const h = period(height, width, width, 1);
  if (h === 1 || h > height * 0.75) return null;
  let dark = 255, light = 0;
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
    const p = pixels[y * width + x];
    const brightness = ((p & 255) + ((p >>> 8) & 255) + ((p >>> 16) & 255)) / 3;
    dark = Math.min(dark, brightness);
    light = Math.max(light, brightness);
    if (light - dark >= 64) return `撮影画像の反復（横${w}px・縦${h}px）`;
  }
  return null;
}

export async function capture(page, shoot = () => page.screenshot({ animations: "disabled" })) {
  const take = async () => {
    const png = await shoot();
    const issue = await page.evaluate(inspectPng, png.toString("base64"));
    return { png, issue };
  };
  const first = await take();
  if (!first.issue) return first;
  await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  return take();
}

// 実際の PNG を使う。検査用の画像はメモリ内だけで生成し、成果物には含めない。
export async function verifyCapture(context) {
  const page = await context.newPage();
  try {
    const samples = await page.evaluate(() => {
      function make(w, h, text = true) {
        const canvas = document.createElement("canvas");
        canvas.width = 900;
        canvas.height = 560;
        const ctx = canvas.getContext("2d");
        ctx.fillStyle = "#111";
        ctx.fillRect(0, 0, canvas.width, canvas.height);
        for (let y = 0; y < canvas.height; y += h) for (let x = 0; x < canvas.width; x += w) {
          ctx.fillStyle = "#222";
          ctx.fillRect(x, y, w, 2);
          ctx.fillRect(x, y, 2, h);
          if (text) {
            ctx.fillStyle = "#fff";
            ctx.fillText("Orders", x + 10, y + 20);
          }
        }
        return canvas.toDataURL().split(",")[1];
      }
      return [make(900, 560), make(900, 70), make(48, 48, false), make(500, 138)];
    });
    const [normal, rows, grid, broken] = samples.map(data => Buffer.from(data, "base64"));
    for (const png of [normal, rows, grid]) {
      assert.equal((await capture(page, () => png)).issue, null);
    }
    const shots = [broken, normal];
    assert.equal((await capture(page, () => shots.shift())).png, normal);
    assert.equal((await capture(page, () => broken)).issue, "撮影画像の反復（横500px・縦138px）");
  } finally {
    await page.close();
  }
}
