import { chromium } from "playwright-core";
import { build } from "vite";
import { mkdir, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { inspect, verifyInspector } from "./inspect.mjs";
import { writeReport } from "./report.mjs";
import { visit } from "./screens.mjs";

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
  const page = await context.newPage();
  page.on("console", msg => {
    if (msg.type() === "error") failures.push(group + " " + msg.text().slice(0,300));
  });
  await page.setViewportSize({width, height});
  let current;
  const open = async (scene = "") => {
    await page.goto(origin + "/index.html?" + scene);
    await page.locator("#root > *").first().waitFor();
    await page.evaluate(() => document.fonts.ready);
    if (scene.startsWith("mini")) {
      await page.waitForFunction(() => document.body.dataset.size);
      await page.setViewportSize(await page.evaluate(() => JSON.parse(document.body.dataset.size)));
    }
  };
  const check = async (name, selector) => {
    current = name;
    const key = width + "-" + name;
    await page.locator(selector).first().waitFor();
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
    if (group === "automation") {
      const labels = await page.locator(".wf-node-title").allTextContents();
      if (!labels.length || labels.some(label => !label.trim() || /^\d+$/.test(label))) issues.push("全体図で工程の意味が消失");
    }
    const focus = page.locator(selector).first();
    const visible = await focus.evaluate(el => new Promise(resolve => {
      const observer = new IntersectionObserver(([entry]) => {
        observer.disconnect();
        resolve(entry.intersectionRatio >= 0.5);
      });
      observer.observe(el);
    }));
    if (!visible) issues.push("初期表示に主情報なし " + selector);
    if (!await page.evaluate(() => [...document.fonts].some(face => face.family.includes("Noto Sans JP") && face.status === "loaded"))) {
      issues.push("日本語フォント未読込");
    }
    const image = key + ".png";
    await page.screenshot({ path: resolve(out, image), animations: "disabled" });
    rows.push({name, image, ...page.viewportSize(), issues});
    if (issues.length) console.error(key, ...issues);
  };
  try {
    await visit(group, {page, open, check});
  } catch (err) {
    failures.push([width, group, current, String(err)].join(" "));
    await page.screenshot({path: resolve(out, width + "-" + group + "-failed.png")}).catch(() => {});
  } finally {
    await page.close();
  }
}
try {
  await verifyInspector(context);
  const jobs = [[360,140,"mini"]];
  for (const size of [[900,560],[1280,820],[1440,900]]) {
    for (const group of ["board","details","work","automation","settings","setup"]) jobs.push([...size,group]);
  }
  for (const w of [1040, 1190]) jobs.push([w,675,"board"]);
  await Promise.all(Array.from({length:3}, async () => {
    while (jobs.length) await run(...jobs.shift());
  }));
} finally {
  await browser.close();
}
rows.sort((a,b) => a.width - b.width || a.name.localeCompare(b.name));
await writeReport(out, rows, failures);
