import { writeFile } from "node:fs/promises";
import { resolve } from "node:path";

// 遷移コードとは独立した必須画面。シナリオの削除や途中終了を見逃さない。
const required = {
  "board": {
    "board": "ボード",
    "running": "進行中",
    "actions": "その他の操作",
    "consult": "相談先",
    "question": "担当からの質問",
    "answer": "回答の編集",
    "single-file": "単一ファイル",
    "reject": "却下理由",
    "approval": "承認依頼",
    "command": "実行内容",
    "changes": "複数ファイル",
    "line-question": "行への指示",
    "review": "要判断",
    "confirm": "手動判定の確認",
    "long-board": "長文の一覧",
    "long-question": "長い質問",
    "long-answer": "長文の回答",
    "long-approval": "長いコマンド",
    "empty": "仕事なし"
  },
  "details": {
    "startup": "起動待ち",
    "queued": "実行役への指示予約",
    "missing-reply": "未読本文の不足",
    "history": "状態の変更",
    "updates": "未読の更新",
    "assistant": "アシスタント",
    "blocked": "ブロック",
    "todo": "新着",
    "own": "自分の担当",
    "done": "完了",
    "properties": "チケット情報",
    "plan": "個別の段階編集"
  },
  "work": {
    "dev": "開発",
    "other-stage": "別の段階の根拠",
    "criteria": "受け入れ要件",
    "phases": "段階の型",
    "pr": "PR",
    "pr-human": "マージ前の確認",
    "checklist": "レビューの型"
  },
  "automation": {
    "workflow": "自動化",
    "add-node": "ノード追加",
    "help": "図の説明",
    "inspector": "ノード設定",
    "log": "実行ログ",
    "collect": "収集",
    "collect-full": "収集の拡大・再配置",
    "organize": "整理",
    "organize-full": "整理の拡大・再配置",
    "execute": "遂行",
    "execute-full": "遂行の拡大・再配置"
  },
  "settings": {
    "effort": "仕事の実績",
    "effort-detail": "実績の内訳",
    "settings": "実行設定",
    "pstack": "pstack の連携",
    "customize": "仕事の進め方",
    "profile": "業務の説明",
    "policy": "自走方針",
    "edit-flow": "自動化の編集",
    "edit-phases": "段階の編集"
  },
  "setup": {
    "setup-0": "初回起動",
    "setup-1": "業務の例",
    "setup-2": "自走方針の例",
    "setup-3": "図の例",
    "setup-4": "段階の例",
    "setup-finish-0": "レビュー要件の例",
    "setup-finish-1": "指示の入力",
    "setup-finish-2": "お手本の入力",
    "setup-finish-3": "変更の確認",
    "setup-finish-4": "ボードの見本",
    "setup-finish-5": "初期設定の完了"
  },
  "mini": {
    "mini-command": "ミニの実行内容",
    "mini-reject": "ミニの却下理由",
    "mini-approval": "ミニの承認",
    "mini-question": "ミニの質問",
    "mini-idle": "ミニの空表示"
  }
};

const labels = Object.assign({}, ...Object.values(required));
const escape = s => String(s).replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll(">","&gt;").replaceAll('"',"&quot;");

export function checkCoverage(rows, failures) {
  const expected = new Set();
  for (const [group, scenes] of Object.entries(required)) {
    const widths = group === "mini" ? [360] : group === "board" ? [900,1040,1190,1280,1440] : [900,1280,1440];
    for (const width of widths) for (const name of Object.keys(scenes)) expected.add(width + "-" + name + ".png");
  }
  for (const row of rows) if (!expected.delete(row.image)) failures.push("未登録または重複 " + row.image);
  for (const key of expected) failures.push("検査漏れ " + key);
}

export async function writeReport(out, rows, failures) {
  checkCoverage(rows, failures);
  const broken = rows.filter(row => row.issues.length);
  await writeFile(resolve(out, "report.json"), JSON.stringify({failures, rows}, null, 2));
  const title = rows.length + " 通りを描画 · 表示不良 " + broken.length + " 件 · 検査エラー " + failures.length + " 件";
  const links = Object.entries(labels).map(([key,label]) => {
    const matches = rows.filter(row => row.name === key);
    if (!matches.length) return "";
    return '<section><b>'+escape(label)+'</b><div>'+matches.map(row =>
      '<a href="'+escape(row.image)+'" class="'+(row.issues.length ? 'bad' : '')+'" title="'+escape(row.issues.join("\n"))+'">'+row.width+'×'+row.height+'</a>'
    ).join("")+'</div></section>';
  }).join("");
  await writeFile(resolve(out,"index.html"), `<!doctype html>
<html lang="ja"><meta charset="utf-8"><title>Belph · 画面の確認</title>
<style>
body{margin:0;display:flex;background:#101012;color:#eee;font:14px/1.6 system-ui}
nav{width:275px;height:100vh;overflow:auto;border-right:1px solid #353537;flex:none}
header{padding:18px;background:#1b1b1e;position:sticky;top:0}
section{padding:10px 16px;border-bottom:1px solid #303033}
section div{display:flex;flex-wrap:wrap;gap:5px}
a{display:block;padding:3px 6px;color:#b9caff;text-decoration:none;font-size:12px}
a:hover,a:focus-visible{background:#353537}
a[aria-current]{background:#f3f3f3;color:#111}
.bad,pre{color:#ffb2a0}pre{white-space:pre-wrap;overflow-wrap:anywhere}
main{min-width:0;flex:1;height:100vh;overflow:auto}h1{font-size:16px;margin:12px}
img{display:block;max-width:100%;cursor:zoom-in}img.full{max-width:none;cursor:zoom-out}
p{margin:10px;color:#ccc}
</style>
<nav><header>Belph · 実ブラウザー検査<br>${title}<br><a href="report.json">検出結果を見る</a></header>
<pre>${escape(failures.join("\n"))}</pre>${links}</nav>
<main><h1></h1><img alt="選択した状態の画像"><p>画像を押すと原寸と全体表示を切り替えます。左右キーで前後の画像に移動します。</p><pre></pre></main>
<script>
const links=[...document.querySelectorAll('section a')], image=document.querySelector('img');
function show(a){
  if(!a)return;
  document.querySelector('[aria-current]')?.removeAttribute('aria-current');
  a.setAttribute('aria-current','true');
  image.src=a.href;
  document.querySelector('h1').textContent=a.closest('section').querySelector('b').textContent+'　'+a.textContent;
  document.querySelector('main pre').textContent=a.title;
  a.scrollIntoView({block:'nearest'});
}
links.forEach(a=>a.onclick=e=>{e.preventDefault();show(a)});
image.onclick=()=>image.classList.toggle('full');
document.onkeydown=e=>{
  const i=links.indexOf(document.querySelector('[aria-current]'));
  if(e.key==='ArrowRight')show(links[i+1]);
  if(e.key==='ArrowLeft')show(links[i-1]);
};
show(document.querySelector('a.bad') || links.find(a=>a.textContent==='1280×820') || links[0]);
</script></html>`);
  console.log(title, "coverage/ui/index.html");
  if (broken.length || failures.length || !rows.length) {
    for (const error of failures) console.error(error);
    process.exitCode = 1;
  }
}
