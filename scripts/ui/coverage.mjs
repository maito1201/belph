import assert from "node:assert/strict";
import { open } from "node:fs/promises";
import { resolve } from "node:path";

// 検査を起動する側から独立させ、幅・高さや検査群を取り違えた実行を見つける。
const full = [[900,560], [1280,820], [1440,900]];
const intermediate = [...full, [1040,675], [1190,675]];

// 画面定義・主情報・操作の三つを一緒に消しても、既存の確認範囲は失わせない。
// 下限は実行結果から更新しない。検査側で画面幅を変えた場合も実際の寸法で照合する。
export function coverageIssues(required, priorities, rows, baseline) {
  const issues = registrationIssues(required, priorities, rows);
  const tested = new Set(rows.map(({name, group, width, height}) =>
    name + " " + (group === "mini" ? "mini" : width + "×" + height)));
  const standard = ["900×560", "1280×820", "1440×900"];
  const sizes = {standard, intermediate:[...standard, "1040×675", "1190×675"], mini:["mini"]};
  const names = new Set();
  for (const [kind, views] of Object.entries(sizes)) {
    for (const name of baseline[kind]) {
      if (names.has(name)) issues.push("検査下限の状態名が重複 " + name);
      names.add(name);
      const missing = views.filter(view => !tested.has(name + " " + view));
      if (missing.length) issues.push("既存の検査が欠落 " + name + " " + missing.join(" "));
    }
  }
  return issues;
}

function registrationIssues(required, priorities, rows) {
  const issues = [];
  const expected = new Map();
  const registered = new Set();
  for (const [group, states] of Object.entries(required)) {
    // ミニは起動時の幅を画像名に使い、表示後の縦横は内容に合わせて変わる。
    const sizes = group === "mini" ? [[360]] :
      ["board", "reservations", "diff"].includes(group) ? intermediate : full;
    for (const name of Object.keys(states)) {
      if (registered.has(name)) issues.push("必須画面の重複 " + name);
      registered.add(name);
      const selectors = priorities[name];
      if (!Array.isArray(selectors) || !selectors.length || selectors.some(s => typeof s !== "string" || !s.trim()))
        issues.push("主情報の指定漏れ " + name);
      for (const [width,height] of sizes) expected.set(width + "-" + name + ".png", {group, name, width, height});
    }
  }
  for (const name of Object.keys(priorities)) {
    if (!registered.has(name)) issues.push("必須画面の登録漏れ " + name);
  }
  const seen = new Set();
  for (const row of rows) {
    const { group, name, width, height, image } = row;
    const spec = expected.get(image);
    if (!spec) {
      issues.push("未登録の画像名 " + image);
      continue;
    }
    if (seen.has(image)) issues.push("検査結果の重複 " + image);
    seen.add(image);
    if (spec.name !== name) issues.push("画面名の不一致 " + image + " " + name);
    if (spec.group !== group) issues.push("検査群の不一致 " + image + " " + group);
    if (!Number.isSafeInteger(width) || width <= 0 || !Number.isSafeInteger(height) || height <= 0 ||
        (spec.group !== "mini" && (width !== spec.width || height !== spec.height)))
      issues.push("表示寸法の不一致 " + image + " " + width + "×" + height);
  }
  for (const image of expected.keys()) if (!seen.has(image)) issues.push("検査漏れ " + image);
  return issues;
}

function pngIssue(header, width, height) {
  if (header.length < 24 || header.toString("hex", 0, 16) !== "89504e470d0a1a0a0000000d49484452")
    return "PNG ヘッダーが不正";
  if (header.readUInt32BE(16) !== width || header.readUInt32BE(20) !== height)
    return "画像と表示寸法の不一致";
}

// 可変寸法のミニも含め、Playwright から得た表示寸法をディスク上の PNG と照合する。
export async function checkImages(out, rows, failures) {
  for (const { image, width, height } of rows) {
    if (!/^\d+-[a-z0-9-]+\.png$/.test(image)) {
      failures.push("画像名が不正 " + image);
      continue;
    }
    try {
      const file = await open(resolve(out, image));
      try {
        const header = Buffer.alloc(24);
        const { bytesRead } = await file.read(header);
        const issue = pngIssue(header.subarray(0,bytesRead), width, height);
        if (issue) failures.push(issue + " " + image);
      } finally {
        await file.close();
      }
    } catch (error) {
      failures.push("検査画像を読めない " + image + " " + error.code);
    }
  }
}

export function verifyCoverage() {
  const states = { details:{ order:"注文" }, mini:{ receipt:"受領" } };
  const priorities = { order:[".order"], receipt:[".receipt"] };
  const rows = [
    {name:"order", group:"details", width:900, height:560, image:"900-order.png"},
    {name:"order", group:"details", width:1280, height:820, image:"1280-order.png"},
    {name:"order", group:"details", width:1440, height:900, image:"1440-order.png"},
    {name:"receipt", group:"mini", width:227, height:88, image:"360-receipt.png"},
  ];
  const check = sample => registrationIssues(states, priorities, sample);
  const change = patch => check([{...rows[0], ...patch}, ...rows.slice(1)]);
  assert.deepEqual(check(rows), []);
  assert.deepEqual(check(rows.slice(1)), ["検査漏れ 900-order.png"]);
  assert.deepEqual(check([...rows, rows[0]]), ["検査結果の重複 900-order.png"]);
  assert.deepEqual(change({width:1280, height:820}), ["表示寸法の不一致 900-order.png 1280×820"]);
  assert.deepEqual(change({height:900}), ["表示寸法の不一致 900-order.png 900×900"]);
  assert.deepEqual(change({group:"setup"}), ["検査群の不一致 900-order.png setup"]);
  assert.deepEqual(change({name:"receipt"}), ["画面名の不一致 900-order.png receipt"]);
  assert.deepEqual(change({image:"901-order.png"}), ["未登録の画像名 901-order.png", "検査漏れ 900-order.png"]);
  assert.deepEqual(registrationIssues(states, {order:priorities.order}, rows), ["主情報の指定漏れ receipt"]);
  assert.deepEqual(registrationIssues({details:states.details}, priorities, rows.slice(0,3)), ["必須画面の登録漏れ receipt"]);
  const board = rows.map(row => row.group === "details" ? {...row, group:"board"} : row);
  assert.deepEqual(registrationIssues({board:states.details, mini:states.mini}, priorities, board),
    ["検査漏れ 1040-order.png", "検査漏れ 1190-order.png"]);
  // 登録から実行まで一緒に変えた場合。件数が同じでも、元の状態や中間幅がなければ不合格。
  const minimum = {standard:["order"], intermediate:[], mini:["receipt"]};
  assert.deepEqual(coverageIssues(states, priorities, rows, minimum), []);
  assert.deepEqual(coverageIssues({details:states.details}, {order:priorities.order}, rows.slice(0,3), minimum),
    ["既存の検査が欠落 receipt mini"]);
  const swapped = rows.map(row => row.name === "order"
    ? {...row, name:"stock", image:row.width + "-stock.png"} : row);
  assert.deepEqual(coverageIssues({details:{stock:"在庫"}, mini:states.mini}, {stock:[".stock"], receipt:priorities.receipt}, swapped, minimum),
    ["既存の検査が欠落 order 900×560 1280×820 1440×900"]);
  assert.deepEqual(coverageIssues(states, priorities, rows, {...minimum, standard:[], intermediate:["order"]}),
    ["既存の検査が欠落 order 1040×675 1190×675"]);
  const header = Buffer.from("89504e470d0a1a0a0000000d49484452000000e300000058", "hex");
  assert.equal(pngIssue(header, 227, 88), undefined);
  assert.equal(pngIssue(header, 360, 88), "画像と表示寸法の不一致");
  assert.equal(pngIssue(header.subarray(0,20), 227, 88), "PNG ヘッダーが不正");
}
