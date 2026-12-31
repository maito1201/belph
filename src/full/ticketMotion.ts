import { reducedMotion } from "./onboarding/viewTransition";

function onBoard(root: HTMLElement, id: number) {
  return root.querySelector<HTMLElement>(`[data-ticket="${id}"]`);
}

type Origin = { box: DOMRect; label?: DOMRect; title?: DOMRect };
const center = (r: DOMRect) => r.top + r.height / 2;

// 一括予約の単位はチェックした行。選ばなかった行が同じ列に残る位置も覚えておく。
export function resumeOrigins(root: HTMLElement | null, ids: number[]) {
  const positions = new Map<number, Origin>();
  if (!root?.matches(".has-composer .board-content:has(.bcols)") || reducedMotion()) return positions;
  const group = onBoard(root, ids[0])?.closest(".resume-together");
  const rows = group ? group.querySelectorAll<HTMLElement>("[data-ticket]") : [onBoard(root, ids[0])];
  for (const row of rows) {
    const bounds = row?.closest(".bcol-body")?.getBoundingClientRect();
    const box = row?.getBoundingClientRect();
    if (!row || !box?.width || !box.height || !bounds || box.top < bounds.top || box.bottom > bounds.bottom) continue;
    positions.set(Number(row.dataset.ticket), {
      box,
      label: group ? row.querySelector(".num")?.getBoundingClientRect() : undefined,
      title: group ? row.querySelector(".num + span")?.getBoundingClientRect() : undefined,
    });
  }
  return positions;
}

const transfer = "resume-from-list";
const travel = {duration:535, id:transfer};
const settle = "cubic-bezier(.24,0,.2,1)";

// 選んだ行を一つのまとまりで渡す。番号と件名は行の位置から途切れず、
// 行き先が分かってからカードを開き、初めて再開条件を読ませる。
function unfold(card: HTMLElement, from: Origin, end: DOMRect, moving: boolean) {
  const label = card.querySelector<HTMLElement>(".tcard-id");
  const title = card.querySelector<HTMLElement>(".tcard-title");
  if (!label || !title || !from.label || !from.title) return false;
  const number = label.getBoundingClientRect();
  const name = title.getBoundingClientRect();
  const gap = from.title.left - from.label.left;
  // 複数行を一行に切り詰めたり、狭い列で番号と重ねたりしない。
  const range = document.createRange();
  range.selectNodeContents(title);
  if (from.title.height > 26 || name.height > 26 || name.left + gap + range.getBoundingClientRect().width > end.right - 3)
    return false;

  const x = from.label.left - number.left;
  const y = center(from.title) - center(name);
  const mid = center(name) - end.top;
  const right = moving ? 0 : Math.max(0,x);
  const mask = `inset(${mid-15}px ${right}px ${end.height-mid-15}px 0px round 7px)`;
  // 横方向は全件共通。行間を保って元の列から離れ、次に各自の高さに分かれる。
  card.animate([
    {translate:`${x}px 0px`, easing:"cubic-bezier(.31,.05,.22,1)"},
    {translate:"0px 0px", offset:.76},
    {translate:"0px 0px"},
  ], travel);
  card.animate([
    {transform:`translateY(${y}px)`},
    {transform:`translateY(${y}px)`, offset:moving ? .14 : .35, easing:settle},
    {transform:"translateY(0px)", offset:.80},
    {transform:"translateY(0px)"},
  ], travel);
  card.animate([
    {clipPath:mask, backgroundColor:moving ? "var(--bg-raised)" : "var(--bg-card)"},
    {clipPath:mask, offset:.44, easing:settle},
    {clipPath:"inset(0px round 9px)", offset:.80},
    {clipPath:"inset(0px round 9px)", backgroundColor:"var(--bg-card)"},
  ], travel);
  const lift = `0px ${center(name)-center(number)}px`;
  label.animate([{translate:lift},{translate:lift,offset:.44,easing:settle},{translate:"0px 0px",offset:.80}],travel);
  const indent = `${gap + number.left - name.left}px 0px`;
  title.animate([{translate:indent},{translate:indent,offset:.65,easing:settle},{translate:"0px 0px",offset:.92}],travel);
  for (const part of card.querySelectorAll(".tcard-desc > :not(.tcard-foot), .tcard-meta > :not(.tcard-id), .tcard-foot > *"))
    part.animate([{opacity:0},{opacity:0,offset:.77},{opacity:1}], travel);
  return true;
}

// 送信を見届けた一枚だけを追う。番号と題名を元の位置に残したまま出発し、
// 左の要対応に着くところで初めて、内容の違いと次の操作に視線を渡す。
export function followFileResult(from: DOMRect, card: HTMLButtonElement) {
  if (!from.width || !card.animate || reducedMotion() ||
      !card.matches(".has-composer .attention-list .tcard[data-file-result]")) return;
  const lane = card.closest(".bcol-body");
  const end = card.getBoundingClientRect();
  if (!lane || lane.scrollHeight > lane.clientHeight || from.left <= end.right ||
      from.top < 0 || from.bottom > window.innerHeight) return;
  const x = from.left - end.left;
  const y = from.top - end.top;
  const motion = {duration: 420, id: "file-to-review"};
  card.dataset.arriving = "";
  const move = card.animate([
    { translate: `${x}px ${y}px`, easing: "cubic-bezier(.28,0,.13,1)" },
    { translate: "0px 0px", offset: .88 }, { translate: "0px 0px" },
  ], motion);
  // 文字の縮小・半透明化を避け、すべての行が収まる幅を保つ。
  const title = card.querySelector<HTMLElement>(".tcard-title");
  const contents = card.querySelectorAll<HTMLElement>(".tcard-title, .tcard-focus-text, .tcard-sub");
  const range = document.createRange();
  const required = Math.max(from.width, ...Array.from(contents, line => {
    range.selectNodeContents(line);
    const box = range.getBoundingClientRect();
    return box.height > 26 ? end.width : box.width + 32;
  }));
  if (required < end.width && end.width >= 220) {
    card.animate([{width:required+"px"}, {width:required+"px",offset:.32,easing:settle},
      {width:end.width+"px",offset:.84}, {width:end.width+"px"}], motion);
  }
  title?.animate([{color:"var(--fg-strong)"}, {color:"var(--fg-strong)",offset:.65}, {}], motion);
  const clear = () => { delete card.dataset.arriving; };
  void move.finished.then(clear,clear);
}

// 一覧の座標を詳細の切替欄へ引き継がない。移動中でも次の操作を受け付ける。
export function stopBoardMotion(board: HTMLElement) {
  for (const a of board.getAnimations?.({subtree:true}) ?? []) {
    if (a.id === transfer || a.id === "return-to-ticket" || a.id === "ticket-moved" || a.id === "file-to-review") a.cancel();
  }
  for (const card of board.querySelectorAll<HTMLElement>("[data-arriving]")) delete card.dataset.arriving;
}

// 予約できる行が二つ以上残ると選択欄が存続する。外れた行の空きは、
// その仕事が列を離れてから詰める。下のチェック欄と確定ボタンも一緒に追従する。
function closeGaps(root: HTMLElement, positions: Map<number, Origin>) {
  const gaps = [];
  let shift = 0;
  for (const row of root.querySelectorAll<HTMLElement>(".resume-row [data-ticket]")) {
    const from = positions.get(Number(row.dataset.ticket));
    const slot = row.closest(".tslot");
    if (!from || !slot) continue;
    const distance = from.box.top - row.getBoundingClientRect().top;
    if (distance > shift + 1) gaps.push({slot, gap:distance-shift});
    shift = distance;
  }
  for (const {slot, gap} of gaps) {
    slot.animate([
      {marginTop:gap+"px"}, {marginTop:gap+"px",offset:.35,easing:settle},
      {marginTop:"0px",offset:.80}, {marginTop:"0px"},
    ], travel);
  }
}

export function showResumed(root: HTMLElement, ids: number[], positions: Map<number, Origin>) {
  if (reducedMotion()) return;
  const full = root.matches(".has-composer .board-content");
  const rows = [...new Set([...ids, ...positions.keys()])].flatMap(id => {
    const card = onBoard(root,id);
    if (!card?.animate) return [];
    const moving = ids.includes(id);
    const lane = card.closest(moving ? ".bcol-running .bcol-body" : ".attention-list .bcol-body");
    const from = positions.get(id);
    if (!full || !from || !lane || !card.matches(".tcard") || lane.scrollHeight > lane.clientHeight) {
      if (moving) card.animate([{backgroundColor:"var(--bg-raised)"},{}], {duration:620, id:transfer});
      return [];
    }
    return [{card, from, moving, end:card.getBoundingClientRect()}];
  });
  if (full && positions.size > ids.length) closeGaps(root, positions);
  for (const {card,from,moving,end} of rows) {
    if (!unfold(card,from,end,moving)) {
      if (!moving) continue;
      if (from.title) {
        card.animate([{backgroundColor:"var(--bg-raised)"},{}], travel);
        continue;
      }
      const x = from.box.left-end.left;
      const y = center(from.box)-center(end);
      card.animate([{translate:`${x}px ${y}px`},{translate:"0px 0px"}], {duration:420,easing:settle,id:transfer});
    }
    card.dataset.arriving = "";
    const motion = card.getAnimations().find(a => a.id === transfer);
    const done = () => { delete card.dataset.arriving; };
    void motion?.finished.then(done, done);
  }
}
