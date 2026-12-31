import { writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { priorities } from "./priority.mjs";
import { checkImages, coverageIssues, verifyCoverage } from "./coverage.mjs";
import baseline from "./baseline.json" with { type: "json" };

// 遷移コードとは独立した必須画面。シナリオの削除や途中終了を見逃さない。
const required = {
  "board": {
    "board": "ボード",
    "running": "進行中",
    "actions": "その他の操作",
    "consult": "相談先",
    "question": "担当からの質問",
    "question-arrived": "作業履歴を読んでいるときに届いた質問",
    "question-with-draft": "実行役への返信を書いているときに届いた質問",
    "answer": "回答の編集",
    "single-file": "単一ファイル",
    "reject": "却下理由",
    "approval": "承認依頼",
    "command": "実行内容",
    "changes": "複数ファイル",
    "line-question": "行への指示",
    "review": "要判断",
    "review-reported": "レビューは完了し、PR に確認が残る仕事",
    "review-update": "レビュー完了の通知に残る判断",
    "review-unconfirmed": "以前の変更に対するレビューの報告",
    "confirm": "手動判定の確認",
    "long-board": "長文の一覧",
    "long-question": "長い質問",
    "long-answer": "長文の回答",
    "long-approval": "長いコマンド",
    "empty": "仕事なし"
  },
  "diff": {
    "diff-accepted": "送信済みのコメントを確認する",
    "diff-changed": "指定した行が変わったとき",
    "diff-rebound": "新しい行にコメントを移す",
    "diff-live":"実行中の変更にコメントする行を選択",
    "diff-long-start":"長い行コメントの先頭",
    "diff-long-end":"長い行コメントの末尾",
    "diff-edit":"変更行を見ながら日本語のコメントを入力",
    "diff-batch":"別のファイルを含む2件のコメントをまとめて送る",
    "diff-problem":"送信に失敗したコメントを再確認",
    "diff-submitted":"実行役の受信を待つコメント"
  },
  "workspace": {
    "workspace-start":"未着手の仕事を本文のまま開始",
    "workspace-selected":"専用の作業場所と起点を確認",
    "workspace-running":"専用の作業場所で実行中",
    "workspace-location":"実際のフォルダーとブランチを確認",
    "workspace-restart":"同じ作業場所で再開",
    "workspace-error":"準備後の起動失敗と下書き",
    "workspace-detected":"実行役が作った場所を確認",
    "workspace-missing":"見つからない作業場所を再確認",
    "workspace-plain":"Git を使わない仕事の開始"
  },
  "worktree": {
    "worktree-list":"作業ツリー一覧の確認先",
    "worktree-board":"作業ツリーの作成先",
    "worktree-updates":"更新一覧で作成先を照合",
    "worktree-create":"作成するブランチと起点を確認",
    "worktree-verify":"許可の直後に別の確認が届く",
    "worktree-history":"作成の許可と確認の却下を照合",
    "worktree-history-open":"許可済みの作成先とコマンドを照合",
    "worktree-unknown":"複数の権限がある申請では原文を初めから表示",
    "worktree-path":"作成先とGitの実行場所と作業フォルダーを識別",
    "worktree-extra":"コマンドに付いた追加の書き込み先を確認",
    "worktree-mixed":"別操作を含むコマンドの全文"
  },
  "reservations": {
    "reserve-updates":"通知を開いても質問と一括予約の位置、選択と時刻が変わらない",
    "reserve-mixed":"完了と利用制限の通知が混在していても同じ仕事を選べる",
    "reserve-mixed-result":"完了通知と質問が混在していても、予約後に戻り先と選んだ2件の時刻が読める",
    "notice-question":"問いが1件の場合も通知の既読と回答を区別する",
    "reserve-effort": "予約した2件の状態と仕事別の追加対応",
    "reserve-group": "質問の下で共通の更新を待つ3件を確認",
    "reserve-pick": "このうち2件を選択",
    "reserve-group-detail": "予約前に選択中の仕事を確認",
    "reserve-arrival-detail": "予約後の再開時刻と期限、自動実行オフ時の扱い",
    "reserve-result": "予約した2件と個別に残した仕事",
    "reserve-unread-result": "通知を未読のまま2件を予約し、到着した仕事を確認"
  },
  "quotes": {
    "report-overview":"長い一文のある完了報告",
    "report-dense":"完了報告の結論",
    "report-source":"根拠からの引用",
    "report-consult":"引用先の相談",
    "worker-source":"長い返答からの引用",
    "worker-excerpt":"引用した箇所と追加質問",
    "worker-cited":"送信待ちで引用を確認",
    "review-source":"レビュー原文を選択",
    "finished-excerpt":"入力中に完了した仕事の引用"
  },
  "details": {
    "read-request": "在庫表の読み取り申請",
    "edit-arrives": "別件の入力中に届いた編集の申請",
    "edit-denied": "編集は却下済み、指示は送信待ち",
    "edit-on-board": "指示の送信前に詳細を閉じる",
    "edit-sent": "看板で指示の送信を確認",
    "edit-gutter": "スクロールバーのある列で送信を確認",
    "edit-progress": "送信後、次の報告を読む",
    "edit-unconfirmed": "指示の送信を確認できない",
    "edit-withdrawn": "却下後に指示の送信だけを取り消す",
    "file-consent": "却下時と完了報告時の照合を選ぶ",
    "file-notice": "完了列を畳んだまま内容の不一致に気づく",
    "file-same": "報告と独立に二時点の内容の一致を読む",
    "file-reread": "完了報告と同じ本文を読み直した根拠",
    "file-stale": "報告の参照行と最初の変更行を区別",
    "file-unconfirmed": "二時点で同じでも読み直しは未確認",
    "file-consult": "未解決の報告から再確認の依頼を下書き",
    "file-changed": "報告より先に内容の違いを知る",
    "file-unknown": "照合できないときの完了報告",
    "file-report": "実行役だけが成功を申告",
    "file-reviewed": "確認した結果を読みながら次の要対応を選べる",
    "file-back": "完了した仕事に戻る",
    "edit-relayed": "編集を却下したときの指示を送信済み",
    "edit-return": "再読を許可した資料への編集の申請",
    "read-active": "許可が有効な仕事",
    "read-first": "最初の読み取り後",
    "write-file": "書き込みの理由",
    "read-edit": "同じファイルの編集依頼",
    "read-composing": "日本語の変換中",
    "read-while-editing": "代案を残して読み取りを解除",
    "repeat-edit": "再申請の目的と前回の判断",
    "repeat-compare": "却下時の指示と申告を照合",
    "repeat-write": "前回の編集許可と今回の書き込み",
    "limit-reopened-board": "再起動後に残る個別の更新時刻",
    "limit-reopened": "再起動後の個別予約",
    "limit-reopened-unknown-board": "再起動後も更新時刻が未定の仕事",
    "limit-reopened-unknown": "時刻未定の理由と手動再開",
    "limit-rebooked": "停止時の更新予定で予約",
    "read-again": "解除後の再確認",
    "read-manage": "同名ファイルの許可を管理",
    "read-failure": "解除に失敗した対象を再確認",
    "approval-files": "同じフォルダーの別のファイル",
    "approval-scope": "再読み込みの範囲",
    "approval-draft": "操作を却下して代案を送信",
    "approval-standalone": "アシスタントからの依頼",
    "approval-standalone-reply": "アシスタントに代案を送る",
    "approval-list": "ファイル操作の一覧",
    "approval-opencode": "コマンドと指定パス",
    "approval-codex": "実行理由と複数行のコマンド",
    "startup": "起動待ち",
    "queued": "実行役への指示予約",
    "missing-reply": "未読本文の不足",
    "history": "状態の変更",
    "updates": "未読の更新",
    "manual-resume": "一覧から手動で再開",
    "direct-resumed": "再開した仕事の移動先",
    "reserve": "利用制限と回答の受信状況",
    "reserved-list": "再開を予約した仕事の移動先",
    "reserved": "一度だけ再開する予約と取消",
    "reserve-expired": "予約期限を過ぎた理由と直前の回答",
    "reserve-context": "回答時の選択肢",
    "reservation-receipt": "回答の受信後に追加した指示",
    "auto-retry": "自動再試行の予定",
    "auto-retry-detail": "予約時刻と利用枠の再判定",
    "retry-held": "自動実行オフで再試行を保留",
    "handover": "一時停止と完了だけがある場合",
    "handover-updates": "一時停止と完了の変更点",
    "reports": "長い報告の要点",
    "report-full": "報告の全文",
    "decision-switch": "判断中に残る承認と質問",
    "completed-return": "完了後に同じ仕事へ戻る",
    "recover-draft": "未送信の指示を編集",
    "from-mini": "小窓から未送信の仕事へ",
    "limit-board": "利用枠の更新見込みと再開の選択",
    "limit-reset": "利用枠の更新に合わせて再開",
    "limit-scheduled": "日をまたぐ再開時刻と予約期限",
    "limit-unknown": "上限到達・更新時刻未定",
    "reserve-wait": "再開時刻を過ぎても実行枠が空かない場合",
    "reserve-workspace": "予約した作業フォルダーの復旧待ちと予約期限",
    "workspace-cancelled": "予約取消後は作業場所の再確認へ戻る",
    "reserve-late-updates":"更新一覧の予約期限と新しい更新予定",
    "reserve-attention":"予約の変更が必要な仕事",
    "reserve-moved":"利用枠の更新後へ再開を変更",
    "reserve-late": "利用枠の更新が予約期限に間に合わない場合",
    "after-close": "予約実行中に終了後、再び開いた場合",
    "lost-feedback": "却下に添えた理由の未送信",
    "quiet-worker": "実行役の更新が途絶えたとき",
    "finding-discarded": "実現済みの案を見送り、別の案を調査",
    "finding-selected": "改善する箇所と選んだ根拠",
    "finding-board": "本人の判断が必要な案と質問",
    "finding-question": "今回の判断材料と改善対象",
    "finding-context": "選定時の根拠を確認",
    "report-lead": "長い報告の冒頭を確認",
    "recovered-message": "未送信の指示を編集して再開",
    "recovered-list": "再開した仕事と残る要対応を同時に確認",
    "attention-away": "下の仕事を読んでいる間も要対応の残数が分かる",
    "attention-back": "別の仕事を開かずに要対応の先頭に戻る",
    "finished-draft": "返信の入力中に作業が完了",
    "draft-to-consult": "下書きを同じ仕事の相談へ移動",
    "quiet-sent": "進捗を問い合わせた後",
    "returning": "仕事に戻ったときの要点",
    "update-list": "未送信・返答・完了",
    "undelivered": "届かなかった指示",
    "reply-read": "指示と返答の照合",
    "reply-seen": "既読後のやりとり",
    "assistant": "アシスタント",
    "blocked": "ブロック",
    "todo": "新着",
    "own": "自分の担当",
    "done": "完了",
    "properties": "チケット情報",
    "plan-stage": "仕事に段階を追加",
    "plan": "個別の段階編集",
    "throttled-chat": "アシスタントの利用制限",
    "throttled-worker": "実行役の利用制限",
    "resumed": "実行役の再開",
    "reply-to": "実行役の返答を引用",
    "slash-guide": "質問を書きながら手順を選ぶ",
    "reply-guide": "引用と手順を付けた下書き",
    "reply-edit": "引用・手順を保って質問を訂正",
    "reply-queued": "返答を指定した追加指示",
    "pstack-audit": "開発規約を検査に移す手順",
    "pstack-audit-draft": "規約の監査を問い合わせる下書き",
    "worker-guides": "実行役への質問に使える手順",
    "guide-draft": "手順を指定した質問の下書き"
  },
  "work": {
    "dev": "開発",
    "dev-approval": "開発から操作の確認",
    "pr-chat": "PR からの相談",
    "pr-review": "PR からレビューの判断",
    "other-stage": "別の段階の根拠",
    "criteria": "受け入れ要件",
    "phases": "段階の型",
    "pr": "PR",
    "pr-human": "マージ前の確認",
    "pr-before-merge-detail": "レビュー完了の仕事に残る確認事項",
    "checklist": "レビューの型"
  },
  "automation": {
    "workflow": "自動化",
    "workflow-name": "起点名を図と設定で確認",
    "workflow-draft": "画面を往復した後の未保存の図",
    "workflow-connected": "新しい条件の接続元と未保存の線",
    "workflow-conflict": "別の更新と下書きの照合",
    "add-node": "ノード追加",
    "help": "図の説明",
    "inspector": "ノード設定",
    "log": "実行ログ",
    "completed-log": "新しい実行が届いた後の完了経路",
    "failed-log": "失敗した実行の経路",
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
    "effort-independent": "追加対応なしの仕事",
    "settings": "実行設定",
    "pstack-usage": "手順の適用対象",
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
    "setup-2": "任せることと本人判断",
    "setup-policy-full": "既定の自走方針の全文",
    "setup-policy-motion": "入力欄を開いたあとに追記行を確認",
    "setup-policy-added": "引き継いだ条件の確認",
    "setup-policy-long": "保存した方針の末尾まで確認",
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
    "mini-worktree":"小窓で作成先とコマンドを読む",
    "mini-worktree-path":"小窓で異なる作業場所を確認",
    "mini-worktree-path-end":"小窓で長い作成先を原文と照合",
    "mini-worktree-long":"小窓で長い説明を読む前の誤許可を防ぐ",
    "mini-worktree-end":"小窓で実行内容を末尾まで確認",
    "mini-long-command": "長い実行内容の確認",
    "mini-command-end": "最後の行を確認",
    "mini-command": "ミニの実行内容",
    "mini-reject": "ミニの却下理由",
    "mini-write": "ミニで理由の末尾まで確認",
    "mini-compare": "ミニで編集却下と照合を選ぶ",
    "mini-edit": "読み取りと編集の区別",
    "mini-scope": "ミニの許可範囲",
    "mini-file": "ミニのファイル確認",
    "mini-reread": "ミニで却下後の読み取りを確認",
    "mini-approval": "ミニの承認",
    "mini-source": "同じ内容に戻っても報告の根拠が違う",
    "mini-difference": "小窓で却下時との違いを確認",
    "mini-delivery": "小窓での指示の送信状況",
    "mini-reserve": "小窓の再開予約",
    "mini-reopened-unknown": "再起動後の小窓に更新時刻未定と予約なし",
    "mini-mixed": "小窓で複数の停止より先に質問を確認",
    "mini-late": "小窓で再開予約の期限と利用枠の更新予定を比較",
    "mini-running": "小窓で実行中の件数を確認",
    "mini-quiet": "更新のない仕事で送信待ち",
    "mini-await": "更新のない仕事で返答待ち",
    "mini-retry": "ミニの自動再試行",
    "mini-throttled": "ミニの手動再開",
    "mini-question": "ミニの質問",
    "mini-idle": "ミニの空表示"
  }
};

const labels = Object.assign({}, ...Object.values(required));
const escape = s => String(s).replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll(">","&gt;").replaceAll('"',"&quot;");

export function checkCoverage(rows, failures) {
  failures.push(...coverageIssues(required, priorities, rows, baseline));
}

export async function writeReport(out, rows, failures) {
  verifyCoverage();
  checkCoverage(rows, failures);
  await checkImages(out, rows, failures);
  const broken = rows.filter(row => row.issues.length);
  await writeFile(resolve(out, "report.json"), JSON.stringify({failures, rows}, null, 2));
  const title = rows.length + " 通りを描画 · 自動検出 " + broken.length + " 画面 · 検査エラー " + failures.length + " 件";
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
<main><h1></h1><img alt="選択した状態の画像"><p>画像を押すと原寸と全体表示が切り替わります。左右キーで前後に移動します。</p>
<p>最初に目に入る情報、判断が終わるまでの操作、遷移中の読みやすさ、実機での表示は別途確認してください。</p><pre></pre></main>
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
  console.log("自動検査の範囲のみ。画面の目的・操作動画・実機での評価は別途必要です。");
  if (broken.length || failures.length || !rows.length) {
    for (const error of failures) console.error(error);
    process.exitCode = 1;
  }
}
