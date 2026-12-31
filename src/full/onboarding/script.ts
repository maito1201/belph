// 初期設定とパーソナライズ設定の対話の台本。Belph が言う固定の文と、拍の並び。
// 回答への返事と、裏で先に取る問い（履歴からの推定・自走方針への持ち越し）は、アシスタントの応答を使う。

import type { Beat, ObMode } from "./types";

/** 章の名前。添字が Beat.chapter */
export const CHAPTERS = ["はじめに", "業務の説明", "自走方針", "オートメーション", "段階と受け入れ要件"] as const;
/** 変更の対話では、最初の章をこの名前で出す */
export const EDIT_CHAPTER = "変更";

/** 読む拍で「質問・修正を頼む」を押した時の入力欄の案内 */
export const QUESTION_PLACEHOLDER = "質問や、直したいことを入力";

// 回答候補は、どの利用者が押しても事実と食い違わない物だけにする。
// local の候補は保存する物が無いので、アシスタントを呼ばずに次へ進む

/** 初期設定の拍。上から順に進む */
export const SETUP: Beat[] = [
  {
    id: "0",
    chapter: 0,
    first: true,
    scene: "hello",
    pre: ["はじめまして、Belph です。GitHub などからあなたの仕事を集めて、AI に進めさせます。あなたの判断が要る時だけ、声をかけます。"],
    // 履歴の分析は時間がかかるので、説明を読んでいる間に済ませる
    prefetch: "profile_guess",
  },
  { id: "1", chapter: 0, scene: "four", pre: ["使い始める前に、4つ決めます。途中でやめても、続きから再開できます。"] },
  {
    id: "2",
    chapter: 1,
    first: true,
    scene: "profile",
    pre: ["この内容をもとに仕事を探します。次に、あなたの担当業務を確認します。"],
    // この章から再開した時は、ここで取りに行く
    prefetch: "profile_guess",
  },
  {
    id: "3",
    chapter: 1,
    scene: "profile",
    pre: [],
    ask: { step: "profile_role", fromPrefetch: "profile_guess", candidates: [{ label: "合っています" }], placeholder: "合っているか、違う所を入力" },
  },
  {
    id: "4",
    chapter: 1,
    scene: "profile",
    pre: ["決まった曜日にやる作業はありますか？"],
    ask: { step: "profile_routine", candidates: [{ label: "特にありません", local: true }], placeholder: "決まった曜日にやる作業を入力" },
  },
  {
    id: "5",
    chapter: 1,
    scene: "profile",
    pre: ["AI に任せたくないことはありますか？"],
    // 任せる範囲と作業ディレクトリは、任せたくないことが無くても保存する
    ask: { step: "profile_delegate", candidates: [{ label: "特にありません" }], placeholder: "AI に任せたくないことを入力" },
  },
  {
    id: "6",
    chapter: 2,
    first: true,
    scene: "policy",
    pre: ["自分で判断したい作業は、あとからでも追加できます。"],
    prefetch: "policy_carry",
  },
  {
    id: "7",
    chapter: 2,
    scene: "policy",
    pre: [],
    ask: { step: "policy", fromPrefetch: "policy_carry", candidates: [{ label: "これでいい", local: true }], placeholder: "変えたい所を入力" },
  },
  {
    id: "8",
    motion: {},
    chapter: 3,
    first: true,
    scene: "wf",
    pre: ["3つめはオートメーションです。あなたが席を外している間、Belph は5分ごとに、この3つのステップを左から順に進めます。収集が仕事を見つけ、整理が次にやることを決め、遂行が AI に作業させます。"],
  },
  {
    id: "9",
    motion: {},
    chapter: 3,
    scene: "wf",
    pre: ["まず収集です。GitHub を1回見て、あなたの Issue や PR に変化が無いかを確かめます。AI は使いません。変化が無ければ、その回はここで終わりです。"],
  },
  {
    id: "9.5",
    motion: {},
    chapter: 3,
    scene: "wf",
    pre: ["あなたに Issue『注文キャンセルの返金』が割り当てられたとします。収集がそれを見つけ、チケット #12 を作りました。チケットは、Belph が扱う仕事1件のことです。AI を使うのは、こうして変化があった時だけです。"],
  },
  {
    id: "10",
    motion: {},
    chapter: 3,
    scene: "wf",
    pre: ["次は整理です。変化があったチケットごとに、次にやることを1つ決めます。#12 は新しい仕事なので、実装から始めると決めました。"],
  },
  {
    id: "10.5",
    motion: {},
    chapter: 3,
    scene: "wf",
    pre: ["最後が遂行です。AI に作業させます。この AI を、Belph では実行役と呼びます。実行役は作業のあと、受け入れ要件を満たしたかどうかを、根拠をつけて報告します。受け入れ要件は、何ができていれば終わりかを書いた項目です。#12 は、実装の項目を1つ満たしました。"],
  },
  {
    id: "10.7",
    motion: { lateFrom: 1 },
    chapter: 3,
    scene: "wf",
    pre: [
      "5分後、また左から回ります。整理が、まだ満たしていない項目を見つけ、遂行がそれを実行役にやらせます。全部満たしたので、#12 は次の段階のレビューへ進みました。",
      "これを、最後の段階が済むまで繰り返します。あなたに聞くのは、人にしか決められない時だけです。",
    ],
  },
  {
    id: "11",
    motion: { lateFrom: 1 },
    chapter: 3,
    scene: "wf",
    pre: [
      "オートメーションの内容は、細かく設定できます。足したいステップや、変えたいステップがあれば、私に言ってください。",
      "たとえば、AI による PR のレビューが要らなければ、止められます。",
    ],
    ask: {
      step: "automation",
      candidates: [{ label: "このままでいい", local: true }, { label: "PR のレビューは自分でやるから止めて" }],
      placeholder: "足したい・変えたいステップを入力",
    },
    directNode: "pr_loop",
  },
  {
    id: "12",
    chapter: 3,
    scene: "wf",
    pre: ["Belph は、チケットの受け入れ要件を全部満たすまで、この3つのステップを繰り返します。どんな段階を踏み、何を受け入れ要件にするかで、AI の仕事の出来が決まります。次は、それをあなたの仕事に合わせて決めます。"],
  },
  {
    id: "13",
    motion: { lateFrom: 0 },
    chapter: 4,
    first: true,
    scene: "stages",
    pre: ["実装やレビューなど、各段階で何を確かめれば完了かを決めます。"],
  },
  {
    id: "13.5",
    motion: {},
    chapter: 4,
    scene: "stages",
    pre: ["Belph が仕事に必要な段階を選びます。例えば小さな修正では、実装とレビューだけを行います。"],
  },
  {
    id: "14",
    chapter: 4,
    scene: "stages",
    pre: ["変更してはいけないファイルや禁止したい操作はありますか？"],
    ask: { step: "stages_rules", candidates: [{ label: "特にありません", local: true }], placeholder: "AI に守らせたいことを入力" },
  },
  {
    id: "15",
    chapter: 4,
    scene: "stages",
    pre: ["参考にしたい PR や設計書はありますか？　同じ基準で確認できるよう、受け入れ要件に加えます。"],
    ask: { step: "stages_examples", candidates: [{ label: "特にありません", local: true }], placeholder: "お手本にする PR や設計書を入力" },
  },
  {
    id: "15.5",
    chapter: 4,
    scene: "stages",
    pre: ["ほかに変更したい段階や、省きたい段階はありますか？"],
    ask: { step: "stages_rest", candidates: [{ label: "これでいい", local: true }], placeholder: "変えたい段階と内容を入力" },
  },
  { id: "16", chapter: 4, scene: "board", pre: ["これで決まりました。"], whenCollecting: "今ある仕事を集めてきます。" },
];

/** 変更の拍。最初の問いに答えた後は、2つめの問いを繰り返す。local の候補で対話を終える */
export const EDIT: Beat[] = [
  {
    id: "E",
    chapter: 0,
    first: true,
    scene: "four",
    pre: ["何を変えたいですか？"],
    ask: { step: "edit", candidates: [], placeholder: "変えたいこと、困っていることを入力" },
  },
  {
    id: "again",
    chapter: 0,
    scene: "four",
    pre: ["ほかに変えたいことはありますか？"],
    ask: { step: "edit", candidates: [{ label: "もう無い", local: true }], placeholder: "変えたいこと、困っていることを入力" },
  },
];

/** 拍で Belph が言う文。collects: 業務の説明があって、初期設定の後に仕事を集める */
export function linesOf(beat: Beat, collects: boolean): string[] {
  if (!beat.whenCollecting || !collects) return beat.pre;
  return [...beat.pre.slice(0, -1), beat.pre[beat.pre.length - 1] + beat.whenCollecting];
}

export const beatsOf = (mode: ObMode): Beat[] => (mode === "setup" ? SETUP : EDIT);

/** 次の拍の位置。変更は2つめの問いを繰り返す。初期設定の最後の拍の先は無い（-1） */
export function nextPos(mode: ObMode, pos: number): number {
  if (mode === "edit") return EDIT.length - 1;
  return pos < SETUP.length - 1 ? pos + 1 : -1;
}

/** 章の頭の拍の位置。その章に頭が無ければ -1 */
export function chapterStart(mode: ObMode, chapter: number): number {
  return beatsOf(mode).findIndex((b) => b.first && b.chapter === chapter);
}
