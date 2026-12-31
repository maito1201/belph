import { verifyBoardMove } from "./boardMove.mjs";
import { withBrowserFocus } from "./ime.mjs";
import { chromium } from "playwright-core";
import { build } from "vite";
import { mkdir, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { inspect, verifyInspector, watchOpening } from "./inspect.mjs";
import { writeReport } from "./report.mjs";
import { visit } from "./screens.mjs";
import { checkPriority, verifyPriority } from "./priority.mjs";
import { capture, verifyCapture } from "./capture.mjs";

const out = resolve("coverage/ui");
await mkdir(out, { recursive: true });
// 古い正常結果を今回の結果と取り違えない。
await writeFile(resolve(out,"index.html"), '<!doctype html><meta charset="utf-8">検査はまだ完了していません。');
await writeFile(resolve(out,"report.json"), JSON.stringify({failures:["未完了"], rows:[] }));
const result = await build({
  root: resolve("scripts/ui"), configFile: false, logLevel: "error",
  build: { write: false, assetsInlineLimit: 0 },
});
const files = new Map(result.output.map(file => ["/" + file.fileName, file]));
const types = { html: "text/html; charset=utf-8", js: "text/javascript", css: "text/css", woff2: "font/woff2", png: "image/png" };

async function launch() {
  if (process.env.BELPH_CHROMIUM) return chromium.launch({ executablePath: process.env.BELPH_CHROMIUM });
  for (const channel of ["chrome", "msedge", undefined]) {
    try { return await chromium.launch({ channel }); }
    catch (err) { if (!channel) throw new Error("Chrome または Edge が必要です。実行ファイルを BELPH_CHROMIUM でも指定できます。", {cause: err}); }
  }
}
const browser = await launch();
const rows = [];
const context = await browser.newContext({ locale: "ja-JP", reducedMotion: "reduce", serviceWorkers: "block" });
const origin = "http://belph.test";
const failures = [];
// 検査用にメモリ内でビルドしたファイルだけを返す。サーバーの起動も外部への通信も不要。
await context.route("**/*", route => {
  const url = new URL(route.request().url());
  const file = url.origin === origin && files.get(url.pathname);
  if (!file) {
    failures.push("予期しないリクエスト " + url.pathname);
    return route.abort();
  }
  return route.fulfill({ contentType: types[file.fileName.split(".").pop()], body: file.code ?? Buffer.from(file.source) });
});
context.on("weberror", err => failures.push(String(err.error())));
context.setDefaultTimeout(4000);
async function run(width, height, group) {
  const page = await withBrowserFocus(() => context.newPage());
  page.on("console", msg => {
    if (msg.type() === "error") failures.push(group + " " + msg.text().slice(0,300));
  });
  await page.setViewportSize({width, height});
  let current;
  const open = async (scene = "") => {
    await page.goto(origin + "/index.html?" + scene);
    await page.locator(scene.startsWith("mini") ? ".mini-root" : "#root > *").first().waitFor();
    await page.evaluate(() => document.fonts.ready);
    if (group === "settings") await page.evaluate(watchOpening, ".ob-four .settings-section");
    if (scene.startsWith("mini")) {
      await page.waitForFunction(() => document.body.dataset.size);
      await page.setViewportSize(await page.evaluate(() => JSON.parse(document.body.dataset.size)));
    }
  };
  const check = async (name, selector) => {
    current = name;
    const key = width + "-" + name;
    await page.locator(selector).first().waitFor();
    const opening = name === "customize" ? await page.evaluate(() => window.openingIssues()) : [];
    await page.evaluate(async () => {
      await new Promise(done => requestAnimationFrame(done));
      for (const a of document.getAnimations()) {
        if (a.playState === "running" && Number.isFinite(a.effect?.getComputedTiming().endTime)) a.finish();
      }
      await document.fonts.ready;
      await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
    });
    if (group === "mini") {
      await page.waitForFunction(() => {
        const el = document.querySelector(".mini-root");
        const size = JSON.parse(document.body.dataset.size);
        return size.height >= el.offsetHeight && size.width >= el.offsetWidth;
      });
      await page.setViewportSize(await page.evaluate(() => JSON.parse(document.body.dataset.size)));
    }
    const issues = await page.evaluate(inspect);
    issues.push(...opening);
    issues.push(...await checkPriority(page, name));
    if (group === "automation") {
      const labels = await page.locator(".wf-node-title").allTextContents();
      if (!labels.length || labels.some(label => !label.trim() || /^\d+$/.test(label))) issues.push("全体図で工程の意味が消失");
    }
    const focus = page.locator(selector).first();
    const visible = await focus.evaluate(el => new Promise(resolve => {
      const observer = new IntersectionObserver(([entry]) => {
        observer.disconnect();
        resolve(entry.intersectionRatio >= 0.999);
      });
      observer.observe(el);
    }));
    if (!visible) issues.push("初期表示に主情報なし " + selector);
    if (!await page.evaluate(() => [...document.fonts].some(face => face.family.includes("Noto Sans JP") && face.status === "loaded"))) {
      issues.push("日本語フォント未読込");
    }
    const image = key + ".png";
    const { png, issue } = await capture(page);
    if (issue) issues.push(issue);
    await writeFile(resolve(out, image), png);
    rows.push({group, name, image, ...page.viewportSize(), issues});
    if (issues.length) console.error(key, ...issues);
  };
  try {
    if (group === "board") {
      current = "左右移動と列内の並べ替え";
      await verifyBoardMove({page, open});
    }
    if (group === "resize") {
      current = "一覧の高さ変更";
      await verifyBoardHeight(page, open, width, height);
    } else {
      await visit(group, {page, open, check});
    }
  } catch (err) {
    failures.push([width, group, current, String(err)].join(" "));
    await page.screenshot({path: resolve(out, width + "-" + group + "-failed.png")}).catch(() => {});
  } finally {
    await withBrowserFocus(() => page.close());
  }
}

// 標準の高さで偶然行間に揃っていても、入力欄や見出しに半分隠れる文字を検出する。
async function verifyBoardHeight(page, open, width, height) {
  const sizes = [560,566,572,578,586,591,597,606,616,620,642,651,660,675,684,694,700,720,748,780,809,835,847,900];
  for (const view of ["一覧","詳細","相談"]) {
    await page.setViewportSize({width,height});
    await open("returning");
    if (view === "詳細") await page.locator('[data-ticket="12"]').click();
    if (view === "相談") await page.getByRole("button",{name:"アシスタント",exact:true}).click();
    for (const h of sizes) {
      await page.setViewportSize({width,height:h});
      await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
      const errors = (await page.evaluate(inspect)).filter(e => e.startsWith("仕事一覧"));
      if (errors.length) throw new Error([view, width+"×"+h, ...errors].join(" "));
    }
  }
}
try {
  await verifyInspector(context);
  await verifyPriority(context);
  await verifyCapture(context);
  const jobs = [[360,140,"mini"]];
  for (const size of [[900,560],[1280,820],[1440,900]]) {
    for (const group of ["board","reservations","worktree","workspace","diff","details","quotes","work","automation","settings","setup"]) jobs.push([...size,group]);
  }
  for (const w of [1040, 1190]) jobs.push([w,675,"board"], [w,675,"reservations"], [w,675,"diff"]);
  await Promise.all(Array.from({length:3}, async () => {
    while (jobs.length) await run(...jobs.shift());
  }));
  // Windows の別タブの連続リサイズと撮影を重ねない。3画面・全高の検査は同じブラウザーで行う。
  for (const [width, height] of [[900,560], [1280,820]]) await run(width, height, "resize");
} finally {
  await browser.close();
}
rows.sort((a,b) => a.width - b.width || a.name.localeCompare(b.name));
await writeReport(out, rows, failures);
