import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import Sloth, { type SlothMood } from "./Sloth";

describe("Sloth（ロゴマーク）", () => {
  afterEach(cleanup);

  const cases: [SlothMood, string][] = [
    ["sleeping", "Belph: 待機中"],
    ["working", "Belph: 実行中"],
    ["alert", "Belph: 要対応あり"],
    ["happy", "Belph: 本日完了あり"],
  ];

  it.each(cases)("%s は状態が読み上げで分かる", (mood, label) => {
    render(<Sloth mood={mood} />);
    expect(screen.getByRole("img", { name: label })).toBeInTheDocument();
  });

  it("size で拡縮し、状態はクラスで色を変える", () => {
    render(<Sloth mood="working" size={56} className="extra" />);
    const svg = screen.getByRole("img");
    expect(svg).toHaveAttribute("width", "56");
    expect(svg).toHaveAttribute("height", "56");
    expect(svg).toHaveAttribute("viewBox", "0 0 24 24");
    expect(svg).toHaveClass("sloth", "sloth--working", "extra");
  });
});
