import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { moveAcrossBoard } from "./boardKeys";

afterEach(cleanup);

function position(left: number, top = 0, height = 60) {
  return (node: HTMLElement | null) => {
    if (node) node.getBoundingClientRect = () => new DOMRect(left, top, 180, height);
  };
}

function board(mode = "has-composer", view = "board") {
  render(<div className={mode} data-view={view}>
    <div className="board-content" onKeyDown={moveAcrossBoard}>
      <div className="attention-list">
        <div className="bcol" ref={position(0)}>
          <button data-ticket="9" ref={position(0, 40, 120)}>返品の扱い</button>
          <input type="checkbox" />
        </div>
      </div>
      <div className="bcols">
        <div className="bcol" ref={position(600)}>
          <button data-ticket="15" ref={position(600, 40)}>入荷待ち</button>
        </div>
        <div className="bcol-stack" ref={position(400)}>
          <div className="bcol"><button data-ticket="13" ref={position(400, 40)}>棚卸し</button></div>
          <div className="bcol"><button data-ticket="18" ref={position(400, 150)}>売上の集計</button></div>
        </div>
        <div className="bcol" ref={position(200)}>
          <button data-ticket="16" ref={position(200, 40)}>発注</button>
          <button data-ticket="17" ref={position(200, 110, 140)}>在庫の確認</button>
        </div>
        <div className="bcol" ref={position(800)}>
          <button>完了を開く</button>
          <button data-ticket="8" ref={position(800, 40, 0)}>非表示</button>
        </div>
      </div>
    </div>
  </div>);
}

it("DOM の順番を変えずに隣の列へ移り、上下に分かれた実行中の列でも近い高さを選ぶ", () => {
  board();
  screen.getByText("返品の扱い").focus();
  for (const name of ["発注", "棚卸し", "入荷待ち"]) {
    expect(fireEvent.keyDown(document.activeElement!, {key:"ArrowRight"})).toBe(false);
    expect(screen.getByText(name)).toHaveFocus();
  }
  expect(fireEvent.keyDown(document.activeElement!, {key:"ArrowRight"})).toBe(true);
  expect(screen.getByText("入荷待ち")).toHaveFocus();
  screen.getByText("在庫の確認").focus();
  fireEvent.keyDown(document.activeElement!, {key:"ArrowRight"});
  expect(screen.getByText("売上の集計")).toHaveFocus();
  fireEvent.keyDown(document.activeElement!, {key:"ArrowLeft"});
  expect(screen.getByText("在庫の確認")).toHaveFocus();
});

it("上下キー、修飾キー、変換中、選択欄の操作を奪わない", () => {
  board();
  const ticket = screen.getByText("発注");
  ticket.focus();
  for (const opts of [{key:"ArrowUp"}, {key:"ArrowDown", altKey:true}, {altKey:true}, {shiftKey:true},
    {ctrlKey:true}, {metaKey:true}, {isComposing:true}]) {
    expect(fireEvent.keyDown(ticket, {key:"ArrowRight", ...opts})).toBe(true);
    expect(ticket).toHaveFocus();
  }
  const checkbox = screen.getByRole("checkbox");
  checkbox.focus();
  expect(fireEvent.keyDown(checkbox, {key:"ArrowRight"})).toBe(true);
  expect(checkbox).toHaveFocus();
});

it("詳細を開いたままでも隣の状態のカードへ移れる", () => {
  board("has-ticket");
  const ticket = screen.getByText("発注");
  ticket.focus();
  expect(fireEvent.keyDown(ticket, {key:"ArrowLeft"})).toBe(false);
  expect(screen.getByText("返品の扱い")).toHaveFocus();
});

it("他画面の詳細では列を横断しない", () => {
  board("has-ticket", "dev");
  const ticket = screen.getByText("発注");
  ticket.focus();
  expect(fireEvent.keyDown(ticket, {key:"ArrowLeft"})).toBe(true);
  expect(ticket).toHaveFocus();
});
