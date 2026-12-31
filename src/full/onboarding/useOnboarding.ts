// 初期設定とパーソナライズ設定の対話の進行。台本の拍を進め、利用者の回答をアシスタントへ送り、
// 応答で変わった設定を前後の差分から求める。画面（下の帯と場面）は、ここが返す状態だけを描く。

import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
import type { BelphClient } from "../../api/client";
import type { ChatMessage, ChatRole, OnboardingStep, OnboardingTurn, PersonalizeShow, Snapshot } from "../../api/types";
import { errorText } from "../board";
import { diffPersonalization, sceneOf } from "./diff";
import { beatsOf, chapterStart, CHAPTERS, EDIT_CHAPTER, linesOf, nextPos, QUESTION_PLACEHOLDER } from "./script";
import type { Beat, Candidate, Change, ObMode, ObScene, ObTurn, Personalization } from "./types";
import { reducedMotion } from "./viewTransition";

/** 帯に出す発言 */
export interface ObLine {
  key: string;
  role: ChatRole;
  text: string;
  /** 新しい発言が出た後の、前の発言（薄く出す） */
  old: boolean;
  /** 今の拍のやり取り。帯は、これが全部読める高さを取る */
  here: boolean;
}

/** 章の行の1つ */
export interface ObChapter {
  name: string;
  here: boolean;
  /** 初期設定で、まだ先の章 */
  later: boolean;
  /** 押すと、その章の頭へ飛べる */
  canJump: boolean;
}

export interface OnboardingState {
  mode: ObMode;
  beat: Beat;
  turn: ObTurn;
  /** 今見せる場面。変更の対話で設定が変わった時は、変わった所の場面 */
  scene: ObScene;
  chapters: ObChapter[];
  /** 最初の拍（挨拶だけを出す） */
  intro: boolean;
  /** 最初の拍の発言とボタンを消している間 */
  leaving: boolean;
  /** 場面の動きが終わるのを待っている間。終わったら、場面が rest を呼ぶ */
  moving: boolean;
  log: ObLine[];
  /** アシスタントが入力中の印を出す */
  typing: boolean;
  /** 場面に出してよい設定と図。裏で先に取った変更は、その拍に来るまで入らない */
  shown: Personalization;
  /** 手で直せる設定の画面を開いている（利用者が場面・見出し・4項目から開いたか、アシスタントが出した）。
   *  変更の対話で、アシスタントが変えた所を見せている間は null */
  hand: PersonalizeShow | null;
  /** 今の場面を、手で直せる画面に替えられる（Belph が話している間と、場面が動いている間は替えられない） */
  canEdit: boolean;
  /** この拍に入ってから変わった所 */
  changed: Change[];
  /** この拍で設定が実際に変わった。応答が「保存した」と言っても、変わっていなければ false */
  saved: boolean;
  /** 読む拍の主ボタンの文言。出さない時は null */
  primary: string | null;
  candidates: Candidate[];
  /** 入力欄の案内。入力欄を出さない時は null */
  placeholder: string | null;
  canBack: boolean;
  canQuestion: boolean;
  draft: string;
  error: string | null;
}

export interface OnboardingActions {
  /** Enter と →。話している間は最後まで飛ばす。読む拍は次へ。あなたの番は1個目の候補を送る */
  advance(): void;
  /** 前の拍へ。表示だけを戻し、保存した設定は戻さない */
  back(): void;
  /** 章の頭へ飛ぶ。変更の対話では、その章の設定を手で直せる画面を開く（0 は4項目へ戻る） */
  jump(chapter: number): void;
  /** 今の場面の設定を、手で直せる画面で開く */
  edit(show: PersonalizeShow): void;
  /** 手で直せる画面を閉じて、場面へ戻る */
  closeHand(): void;
  pick(candidate: Candidate): void;
  /** 入力欄の文を送る */
  submit(): void;
  setDraft(text: string): void;
  /** 読む拍で、質問の入力欄を出す */
  openQuestion(): void;
  /** 場面の、聞いている場所に直接書いた行を回答として送る */
  answer(text: string): void;
  /** 図のスイッチを直接切り替える（拍の directNode だけ） */
  toggleNode(id: string, enabled: boolean): void;
  /** 場面の動きが終わった。残りの文を言って、読む時間かあなたの番にする */
  rest(): void;
}

export type Onboarding = OnboardingState & OnboardingActions;

export interface UseOnboardingOptions {
  snapshot: Snapshot;
  client: BelphClient;
  mode: ObMode;
  /** アシスタントが書いている途中の文章 */
  streaming: string;
  /** 対話を終える（初期設定の最後の主ボタンと、変更の終わりの候補）。失敗は reject で返す */
  onDone(): Promise<void>;
}

/** 発言が出るまでの間（ms）。場面が入れ替わる時は、場面が現れてから話し始める */
const SAY_AFTER_SWAP = 650;
const SAY_FIRST = 350;
const SAY_NEXT = 700;
const SAY_END = 450;
/** 場面の動きが終わってから、残りの文を言うまで・言う文が無ければ番を渡すまでの間 */
const SAY_AFTER_MOTION = 200;
/** 最初の拍の発言とボタンが消える時間 */
const LEAVE = 160;

/** 変更の対話で、変わった所の場面に当たる章 */
const CHAPTER_OF: Partial<Record<ObScene, number>> = { profile: 1, policy: 2, wf: 3, stages: 4 };
/** 章（1〜4）で直す設定と、その場面 */
const PARTS: PersonalizeShow["part"][] = ["profile", "autonomy", "automation", "stages"];
const SCENE_OF: Record<PersonalizeShow["part"], ObScene> = { profile: "profile", autonomy: "policy", automation: "wf", stages: "stages" };

interface Line {
  key: string;
  role: ChatRole;
  text: string;
  /** 出した拍の位置と、その拍に入った回 */
  pos: number;
  entry: number;
}

/** アシスタントへ送って、応答を待っている1手 */
interface Request {
  step: OnboardingStep;
  /** 裏で先に送った物 */
  prefetch: boolean;
  /** この手の番号。送信が受け付けられるまでは null */
  turn: number | null;
}

class Machine {
  private snapshot: Snapshot;
  private streaming = "";
  private onDone: () => Promise<void> = () => Promise.resolve();
  private readonly beats: Beat[];
  private pos: number;
  /** 拍に入った回数。発言の新旧と、遅れて届いた結果の当て先を見分ける */
  private entry = 0;
  /** 保存してある、到達した章 */
  private chapter: number;
  /** 固定の文のうち、出し終えた数 */
  private revealed = 0;
  private settled = false;
  private sayFirst = SAY_FIRST;
  /** 場面の動きが終わるのを待っている */
  private moving = false;
  /** 同じ場面の、前の拍までの発言 */
  private carried: Line[] = [];
  /** この拍の、固定の文より後の発言（回答と応答） */
  private said: Line[] = [];
  private answered = false;
  private asking = false;
  private draft = "";
  private error: string | null = null;
  private leaving = false;
  private finishing = false;
  private req: Request | null = null;
  /** 変更の対話で開いている、手で直せる設定の画面 */
  private view: PersonalizeShow | null = null;
  /** 裏で送る順番待ち。アシスタントへは1手ずつ送る */
  private queue: OnboardingStep[] = [];
  private sent = new Set<OnboardingStep>();
  private fetched: Partial<Record<OnboardingStep, { messages: ChatMessage[]; error: string | null }>> = {};
  /** 裏で先に取った変更を隠している間の、見せてよい値 */
  private held: Personalization | null = null;
  /** この拍に入った時の値。ここからの差分が、この拍で変わった所 */
  private base: Personalization;
  private timers: ReturnType<typeof setTimeout>[] = [];
  private started = false;
  private lineNo = 0;
  private listeners = new Set<() => void>();
  private state: OnboardingState;

  constructor(
    private readonly client: BelphClient,
    private readonly mode: ObMode,
    snapshot: Snapshot,
  ) {
    this.snapshot = snapshot;
    this.beats = beatsOf(mode);
    this.chapter = snapshot.settings.onboardingChapter;
    // 途中でやめた初期設定は、到達した章の頭から再開する
    this.pos = mode === "setup" ? Math.max(0, chapterStart(mode, this.chapter)) : 0;
    // 場面は拍を始める前に描かれる。動かし終えた姿を先に出さないよう、最初から動きを待つ
    this.moving = !reducedMotion() && this.beat.motion !== undefined;
    this.base = this.live();
    this.state = this.build();
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  getState = () => this.state;

  /** 画面に出た時。最初の拍を始める。出し直された時は、止めた発言の続きから */
  start() {
    if (this.started) this.schedule();
    else {
      this.started = true;
      this.enter(this.pos, true);
    }
  }

  /** 画面から外れた時 */
  stop() {
    this.clearTimers();
  }

  private canEdit(): boolean {
    const scene = this.state.scene;
    return (scene === "profile" || scene === "policy" || scene === "wf" || scene === "stages") && !this.moving && this.settled && !this.blocked();
  }

  /** 変更の対話で、手で直せる設定の画面を開く。null で4項目へ戻る */
  open(view: PersonalizeShow | null) {
    if (this.mode !== "edit") return;
    this.view = view;
    this.emit();
  }

  /** バックエンドの今の状態を受け取る */
  sync(snapshot: Snapshot, streaming: string, onDone: () => Promise<void>) {
    this.onDone = onDone;
    if (snapshot === this.snapshot && streaming === this.streaming) return;
    this.snapshot = snapshot;
    this.streaming = streaming;
    // 変更の対話で、アシスタントに頼んでいない間に変わった設定は、利用者が手で直した物。「アシスタントが変えた所」に数えない
    if (this.mode === "edit" && !this.req && !this.answered) this.base = this.live();
    this.settleRequest();
    this.emit();
  }

  readonly actions: OnboardingActions = {
    advance: () => this.advance(),
    back: () => {
      if (this.blocked() || this.pos === 0) return;
      this.enter(this.pos - 1, false);
    },
    jump: (chapter) => {
      if (this.mode === "edit") {
        if (this.leaving || this.finishing) return;
        this.open(chapter > 0 ? { part: PARTS[chapter - 1] } : null);
        return;
      }
      const to = chapterStart(this.mode, chapter);
      if (this.blocked() || to < 0) return;
      this.enter(to, true);
    },
    edit: (show) => {
      if (!this.canEdit()) return;
      // 見せていた「アシスタントが変えた所」は、見終えた物にする（その上で、手で直す）
      if (this.mode === "edit") this.base = this.shown();
      this.view = show;
      this.emit();
    },
    closeHand: () => {
      this.view = null;
      this.emit();
    },
    pick: (candidate) => this.pick(candidate),
    submit: () => this.submit(),
    setDraft: (text) => {
      this.draft = text;
      this.emit();
    },
    openQuestion: () => {
      if (!this.canQuestion()) return;
      this.asking = true;
      this.emit();
    },
    answer: (text) => {
      if (text.trim()) this.answer(text.trim());
    },
    toggleNode: (id, enabled) => this.toggleNode(id, enabled),
    rest: () => {
      if (!this.moving) return;
      this.moving = false;
      this.sayFirst = SAY_AFTER_MOTION;
      this.schedule();
      this.emit();
    },
  };

  // ---------- 拍の出入り ----------

  private get beat(): Beat {
    return this.beats[this.pos];
  }

  /** この拍で Belph が言う文 */
  private get pre(): string[] {
    return linesOf(this.beat, this.snapshot.settings.workProfile.trim() !== "");
  }

  private enter(to: number, play: boolean) {
    const from = this.beat;
    const next = this.beats[to];
    // 最初の拍と、場面が入れ替わる拍
    const fresh = this.entry === 0 || next.scene !== from.scene;
    // 帯に出すのは、今の場面が続いている間の会話だけ
    if (fresh) this.carried = [];
    else if (to > this.pos || this.mode === "edit") this.carried = [...this.carried, ...this.questionLines(), ...this.said];
    // 戻った時と、同じ拍に入り直した時は、その拍より前の発言だけを残す
    else this.carried = this.carried.filter((l) => l.pos < to);

    // アシスタントが変えた所を見せ終えたら、4項目へ戻る（どれが変わったかが並んで見える）
    if (this.mode === "setup" || this.diff(this.base, this.shown()).length > 0) this.view = null;
    this.clearTimers();
    this.pos = to;
    this.entry++;
    this.said = [];
    this.answered = false;
    this.asking = false;
    this.draft = "";
    this.error = null;
    this.leaving = false;
    this.base = this.shown();
    // 編集を開く時はすぐに入力できるようにする。固定の案内に応答待ちを出さない。
    const instant = this.mode === "edit" || !play || reducedMotion();
    this.moving = !instant && next.motion !== undefined;
    this.revealed = instant ? next.pre.length : 0;
    this.settled = instant || (next.pre.length === 0 && !this.moving);
    this.sayFirst = fresh ? SAY_AFTER_SWAP : SAY_FIRST;

    this.saveChapter(next);
    const need = next.prefetch ?? next.ask?.fromPrefetch;
    if (need && !this.sent.has(need)) {
      this.sent.add(need);
      delete this.fetched[need];
      this.queue.push(need);
      this.pump();
    }
    this.reveal();
    this.schedule();
    this.emit();
  }

  /** 固定の文を1つずつ出す。出し終えたら、読む時間かあなたの番になる。
   *  場面の動きを待っている間は、動きの後に言う文の手前で止まる */
  private schedule() {
    this.clearTimers();
    if (this.settled) return;
    const pre = this.pre;
    const until = this.moving ? Math.min(this.beat.motion?.lateFrom ?? pre.length, pre.length) : pre.length;
    let at = this.sayFirst;
    let said = false;
    for (let i = this.revealed; i < until; i++) {
      const count = i + 1;
      this.later(at, () => {
        this.revealed = count;
        this.emit();
      });
      at += SAY_NEXT;
      said = true;
    }
    if (this.moving) return;
    this.later(said ? at - SAY_NEXT + SAY_END : this.sayFirst, () => {
      this.settled = true;
      this.emit();
    });
  }

  private later(ms: number, fn: () => void) {
    this.timers.push(setTimeout(fn, ms));
  }

  private clearTimers() {
    this.timers.forEach(clearTimeout);
    this.timers = [];
  }

  /** 章の頭に初めて着いたら、到達した章を保存する */
  private saveChapter(beat: Beat) {
    if (this.mode !== "setup" || !beat.first || beat.chapter <= this.chapter) return;
    this.chapter = beat.chapter;
    this.client.updateSettings({ onboardingChapter: beat.chapter }).catch((e) => {
      console.error(e);
      this.error = `進み具合の保存に失敗しました: ${errorText(e)}`;
      this.emit();
    });
  }

  // ---------- アシスタントとのやりとり ----------

  /** 裏で送る順番待ちの先頭を送る */
  private pump() {
    if (this.req) return;
    const step = this.queue.shift();
    if (!step) return;
    // 応答と一緒に設定が変わっても、その問いの拍に着くまでは場面に出さない
    this.held ??= this.live();
    this.request(step, null, null, true, (error) => {
      this.fetched[step] = { messages: [], error };
      // 取れなかった物は、これを使う拍に入り直した時に、もう1度取りに行く
      this.sent.delete(step);
      this.reveal();
    });
  }

  private request(step: OnboardingStep, asked: string | null, text: string | null, prefetch: boolean, onFail: (error: string) => void) {
    const req: Request = { step, prefetch, turn: null };
    this.req = req;
    this.client.onboardingSay(step, asked, text).then(
      (turn) => {
        if (this.req !== req) return;
        req.turn = turn;
        this.settleRequest();
        this.emit();
      },
      (e) => {
        console.error(e);
        if (this.req !== req) return;
        this.req = null;
        onFail(errorText(e));
        this.pump();
        this.emit();
      },
    );
  }

  /** 送った1手の進み。アシスタントが先の応答を終えて、この手を受け取るまでは null */
  private progress(req: Request): OnboardingTurn | null {
    const now = this.snapshot.engine.onboardingTurn;
    return now && now.id === req.turn ? now : null;
  }

  /** 送った1手の応答。応答の途中でも、届いた分を返す */
  private replies(req: Request): ChatMessage[] {
    const at = this.progress(req);
    if (!at) return [];
    return this.snapshot.chat.filter((m) => m.id > at.since && m.role !== "user");
  }

  /** 応答が終わっていれば、待ちを解く。アシスタントは、ほかの手やチケットの知らせにも応答するので、
   *  応答中かどうかではなく、この手の進みで見る。手は送った順に進むので、後の手が進んでいれば、この手は終わっている */
  private settleRequest() {
    const req = this.req;
    const now = this.snapshot.engine.onboardingTurn;
    if (!req || req.turn === null || !now) return;
    if (now.id < req.turn || (now.id === req.turn && !now.done)) return;
    const replies = this.replies(req);
    this.req = null;
    if (req.prefetch) {
      this.fetched[req.step] = { messages: replies, error: null };
      this.reveal();
    } else this.said.push(...replies.map((m) => this.replyLine(m)));
    this.pump();
  }

  /** 裏で先に取った物を、出してよくなったら出す */
  private reveal() {
    const step = this.beat.ask?.fromPrefetch;
    const got = step && this.fetched[step];
    if (got) {
      // その問いの拍に着いた。隠していた変更を、この拍で変わった所として見せる
      this.held = null;
      if (got.error) this.error = `送信に失敗しました: ${got.error}`;
      return;
    }
    // 隠す変更が無かったなら、隠すのをやめる
    if (this.held && !this.req && this.queue.length === 0 && this.diff(this.held, this.live()).length === 0) this.held = null;
  }

  private pending(): boolean {
    return this.req !== null || this.queue.length > 0;
  }

  /** 利用者の発言への応答を待っている間と、画面を離れる途中は、進めない */
  private blocked(): boolean {
    return this.leaving || this.finishing || (this.req !== null && !this.req.prefetch);
  }

  private turn(): ObTurn {
    if (!this.settled || this.blocked()) return "talk";
    if (this.beat.ask && !this.answered) return this.pending() ? "talk" : "ask";
    return "read";
  }

  private canQuestion(): boolean {
    return this.turn() === "read" && this.beat.scene !== "hello" && !this.asking && !this.pending();
  }

  /** 回答への応答が、何も変えずに終わった（アシスタントが確かめの問いを返した時など）。
   *  読む番のまま、同じ問いにもう1度答えられる */
  private reasking(): boolean {
    return this.beat.ask !== undefined && this.answered && !this.asking && this.turn() === "read" && this.diff(this.base, this.live()).length === 0;
  }

  /** 今出せる回答候補。裏で取る問いを取れなかった拍では、聞いていない問いに答える候補を出さない */
  private candidates(): Candidate[] {
    const ask = this.beat.ask;
    if (!ask || this.turn() !== "ask") return [];
    const failed = ask.fromPrefetch !== undefined && !!this.fetched[ask.fromPrefetch]?.error;
    return failed ? ask.candidates.filter((c) => c.local) : ask.candidates;
  }

  // ---------- 操作 ----------

  private advance() {
    if (this.blocked()) return;
    if (!this.settled) {
      this.clearTimers();
      this.revealed = this.pre.length;
      this.settled = true;
      this.moving = false;
      this.emit();
      return;
    }
    const turn = this.turn();
    if (turn === "talk") return;
    if (turn === "ask") {
      const first = this.candidates()[0];
      if (first) this.pick(first);
      return;
    }
    const to = nextPos(this.mode, this.pos);
    if (to < 0) return this.finish();
    // 最初の拍は、発言とボタンが消えてから、次の拍が現れる
    if (this.beat.scene === "hello" && !reducedMotion()) {
      this.leaving = true;
      this.later(LEAVE, () => this.enter(to, true));
      this.emit();
      return;
    }
    this.enter(to, true);
  }

  private pick(candidate: Candidate) {
    if (this.turn() !== "ask") return;
    if (!candidate.local) return this.answer(candidate.label);
    const to = nextPos(this.mode, this.pos);
    if (this.mode === "edit" || to < 0) return this.finish();
    this.enter(to, true);
  }

  private submit() {
    const text = this.draft.trim();
    const turn = this.turn();
    if (turn === "ask") {
      if (text) this.answer(text);
      else this.advance();
      return;
    }
    if (turn !== "read") return;
    if (!text) return this.advance();
    if (this.pending()) return;
    if (this.asking) {
      this.asking = false;
      this.send("question", null, text, () => {
        this.asking = true;
      });
    } else this.answer(text);
  }

  private answer(text: string) {
    const ask = this.beat.ask;
    const again = this.reasking();
    if (!ask || (this.turn() !== "ask" && !again)) return;
    this.answered = true;
    // ここからの差分を、この回答で変わった所にする
    this.held = null;
    this.base = this.live();
    // 裏で先に取った問いと、アシスタントが返した確かめの問いは、もうチャットに保存されている
    const asked = ask.fromPrefetch || again ? null : this.pre.join("\n") || null;
    this.send(ask.step, asked, text, () => {
      this.answered = again;
    });
  }

  /** 利用者の発言を帯に出して、アシスタントへ送る。失敗したら発言を取り消し、書いた文を入力欄に戻す
   *  （場面に直接書いた文も、書いた場所は消えているので、入力欄に戻す）。undo は、送る前の番に戻す */
  private send(step: OnboardingStep, asked: string | null, text: string, undo: () => void) {
    const line = this.line("user", text);
    this.said.push(line);
    this.draft = "";
    this.error = null;
    this.request(step, asked, text, false, (error) => {
      this.said = this.said.filter((l) => l !== line);
      undo();
      this.draft = text;
      this.error = `送信に失敗しました: ${error}`;
    });
    this.emit();
  }

  private toggleNode(id: string, enabled: boolean) {
    if (id !== this.beat.directNode || this.blocked()) return;
    const entry = this.entry;
    const workflow = this.live().workflow;
    this.held = null;
    this.error = null;
    this.client.saveWorkflow({ ...workflow, nodes: workflow.nodes.map((n) => (n.id === id ? { ...n, enabled } : n)) }).then(
      () => {
        // あなたの番に、聞いているノードを止めるのは、言葉で頼むのと同じ
        if (this.entry === entry && !enabled && this.beat.ask) this.answered = true;
        this.emit();
      },
      (e) => {
        console.error(e);
        this.error = `オートメーションの変更に失敗しました: ${errorText(e)}`;
        this.emit();
      },
    );
    this.emit();
  }

  private finish() {
    this.finishing = true;
    this.error = null;
    this.emit();
    this.onDone().then(
      () => {
        this.finishing = false;
        this.emit();
      },
      (e) => {
        console.error(e);
        this.finishing = false;
        this.error = `完了に失敗しました: ${errorText(e)}`;
        this.emit();
      },
    );
  }

  // ---------- 画面に渡す状態 ----------

  private live(): Personalization {
    return { settings: this.snapshot.settings, workflow: this.snapshot.workflow };
  }

  private shown(): Personalization {
    return this.held ?? this.live();
  }

  /** 自走方針は、空なら既定の文で比べる（既定に1行足した時に、足した行だけが差分になる） */
  private diff(before: Personalization, after: Personalization): Change[] {
    const fill = (p: Personalization): Personalization => ({
      ...p,
      settings: { ...p.settings, autoPrompts: { autonomy: p.settings.autoPrompts.autonomy || this.snapshot.defaultAutoPrompts.autonomy } },
    });
    return diffPersonalization(fill(before), fill(after));
  }

  private line(role: ChatRole, text: string): Line {
    return { key: `l${this.lineNo++}`, role, text, pos: this.pos, entry: this.entry };
  }

  private replyLine(m: ChatMessage): Line {
    return { key: `m${m.id}`, role: m.role, text: m.text, pos: this.pos, entry: this.entry };
  }

  /** この拍の問い。固定の文か、裏で先に取った応答 */
  private questionLines(): Line[] {
    const from = this.beat.ask?.fromPrefetch;
    if (from) return (this.fetched[from]?.messages ?? []).map((m) => this.replyLine(m));
    return this.pre.slice(0, this.revealed).map((text, i) => ({ key: `p${this.entry}-${i}`, role: "assistant", text, pos: this.pos, entry: this.entry }));
  }

  private build(): OnboardingState {
    const beat = this.beat;
    const turn = this.turn();
    const req = this.req;
    const shown = this.shown();
    const changed = this.diff(this.base, shown);
    // 変更の対話: アシスタントが変えた所があれば、それを見せる。無ければ、開いてある設定の画面
    // 初期設定: 利用者が場面から開いた、手で直せる画面
    const hand = this.mode === "setup" || changed.length === 0 ? this.view : null;
    const scene = this.mode === "edit" && changed.length > 0 ? sceneOf(changed[0]) : hand ? SCENE_OF[hand.part] : beat.scene;
    const chapter = this.mode === "edit" ? (CHAPTER_OF[scene] ?? 0) : beat.chapter;
    const intro = beat.scene === "hello";

    // 応答の途中の発言。裏で先に送った物は、その問いの拍で待っている時だけ出す
    // 先の応答が終わるのを待っている間に流れる文は、この手への応答ではない
    const answering = req !== null && this.progress(req) !== null;
    const awaited = answering && (!req.prefetch || beat.ask?.fromPrefetch === req.step);
    const lines = [...this.carried, ...this.questionLines(), ...this.said];
    if (req && !req.prefetch) lines.push(...this.replies(req).map((m) => this.replyLine(m)));
    if (awaited && this.streaming) lines.push({ key: "stream", role: "assistant", text: this.streaming, pos: this.pos, entry: this.entry });
    // 新しい発言が出たら、それより前の発言は薄くする。道具の実行の行は、拍が変わるまで薄くしない
    const newest = lines.reduce((at, l, i) => (l.role !== "activity" ? i : at), -1);
    const log = lines.map((l, i) => ({
      key: l.key,
      role: l.role,
      text: l.text,
      old: l.role === "activity" ? l.entry !== this.entry : i < newest,
      here: l.entry === this.entry,
    }));

    return {
      mode: this.mode,
      beat,
      turn,
      scene,
      chapters: CHAPTERS.map((name, c) => ({
        name: this.mode === "edit" && c === 0 ? EDIT_CHAPTER : name,
        here: c === chapter,
        later: this.mode === "setup" && c > chapter,
        canJump: c !== chapter && (this.mode === "edit" || chapterStart(this.mode, c) >= 0),
      })),
      intro,
      leaving: this.leaving,
      moving: this.moving,
      log,
      typing: turn === "talk" && !this.leaving && !(awaited && this.streaming),
      shown,
      hand,
      canEdit: hand === null && scene !== "hello" && scene !== "four" && scene !== "board" && !this.moving && this.settled && !this.blocked(),
      changed,
      saved: changed.length > 0,
      primary: turn !== "read" ? null : intro ? "はじめる" : this.mode === "setup" && nextPos(this.mode, this.pos) < 0 ? "ボードを使い始める" : "次へ",
      candidates: this.candidates(),
      placeholder: beat.ask && (turn === "ask" || this.reasking()) ? beat.ask.placeholder : turn === "read" && this.asking ? QUESTION_PLACEHOLDER : null,
      canBack: this.pos > 0,
      canQuestion: this.canQuestion(),
      draft: this.draft,
      error: this.error,
    };
  }

  private emit() {
    this.state = this.build();
    this.listeners.forEach((l) => l());
  }
}

/** 対話の進行。mode は、画面に出ている間は変えない（変える時は、画面ごと出し直す） */
export function useOnboarding(options: UseOnboardingOptions): Onboarding {
  const { snapshot, client, mode, streaming, onDone } = options;
  const [machine] = useState(() => new Machine(client, mode, snapshot));
  useEffect(() => {
    machine.start();
    return () => machine.stop();
  }, [machine]);
  useEffect(() => {
    machine.sync(snapshot, streaming, onDone);
  }, [machine, snapshot, streaming, onDone]);
  // アシスタントが出すと決めた画面を開く
  useEffect(() => {
    let off: (() => void) | undefined;
    let gone = false;
    void client.listen("personalize-show", (show) => machine.open(show)).then((unlisten) => {
      if (gone) unlisten();
      else off = unlisten;
    });
    return () => {
      gone = true;
      off?.();
    };
  }, [machine, client]);
  const state = useSyncExternalStore(machine.subscribe, machine.getState);
  return useMemo(() => ({ ...state, ...machine.actions }), [state, machine]);
}
