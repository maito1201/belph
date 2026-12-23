import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import BelphMark, { type MarkMood } from "./BelphMark";

describe("BelphMark（ロゴマーク）", () => {
  afterEach(cleanup);

  const cases: [MarkMood, string][] = [
    ["sleeping", "Belph: 待機中"],
    ["working", "Belph: 実行中"],
    ["alert", "Belph: 要対応あり"],
    ["happy", "Belph: 本日完了あり"],
  ];

  it.each(cases)("%s は状態が読み上げで分かる", (mood, label) => {
    render(<BelphMark mood={mood} />);
    expect(screen.getByRole("img", { name: label })).toBeInTheDocument();
  });

  it("size で拡縮し、状態はクラスで色を変える", () => {
    render(<BelphMark mood="working" size={56} className="extra" />);
    const svg = screen.getByRole("img");
    expect(svg).toHaveAttribute("width", "56");
    expect(svg).toHaveAttribute("height", "56");
    expect(svg).toHaveAttribute("viewBox", "0 0 24 24");
    expect(svg).toHaveClass("belph-mark", "belph-mark--working", "extra");
  });

  it("ロゴの画像を、文字色で塗る形として使う", () => {
    const { container } = render(<BelphMark mood="sleeping" />);
    const mask = container.querySelector("mask");
    expect(mask?.querySelector("image")).toHaveAttribute("href", expect.stringContaining("belph-mark"));
    const logo = container.querySelector(".belph-mark__logo");
    expect(logo).toHaveAttribute("fill", "currentColor");
    expect(logo).toHaveAttribute("mask", `url(#${mask?.id})`);
  });
});
