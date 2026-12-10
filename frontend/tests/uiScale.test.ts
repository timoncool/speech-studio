import { describe, expect, it } from "vitest";
import { clampUiScale, menuPlacement, scaleForKey } from "../src/lib/uiScale";

describe("interface scale", () => {
  it("keeps to 90-150 per cent in steps of ten", () => {
    expect(clampUiScale(80)).toBe(90);
    expect(clampUiScale(155)).toBe(150);
    expect(clampUiScale(114)).toBe(110);
    expect(clampUiScale(Number.NaN)).toBe(100);
  });

  it("answers Ctrl and plus, minus and nought", () => {
    expect(scaleForKey("=", 100)).toBe(110);
    expect(scaleForKey("+", 150)).toBe(150);
    expect(scaleForKey("-", 100)).toBe(90);
    expect(scaleForKey("0", 130)).toBe(100);
    expect(scaleForKey("a", 100)).toBeNull();
  });
});

describe("the block menu's place", () => {
  it("puts the menu at the pointer when it fits", () => {
    expect(menuPlacement(100, 100, 1000, 800, 1)).toEqual({ left: 100, top: 100 });
  });

  it("takes the page's zoom off the pointer and the window", () => {
    // At 150% the pointer is measured as drawn: the zoomed page puts the menu at a third of that.
    expect(menuPlacement(300, 300, 1500, 1200, 1.5)).toEqual({ left: 200, top: 200 });
  });

  it("keeps the menu inside the zoomed window near its edges", () => {
    expect(menuPlacement(990, 790, 1000, 800, 1)).toEqual({ left: 776, top: 480 });
    // A 150% window is 1000 zoomed pixels wide, so the menu's left stops at 776 of them.
    expect(menuPlacement(1490, 1190, 1500, 1200, 1.5)).toEqual({ left: 776, top: 480 });
  });

  it("treats a missing or broken scale as no zoom", () => {
    expect(menuPlacement(100, 100, 1000, 800, 0)).toEqual({ left: 100, top: 100 });
    expect(menuPlacement(100, 100, 1000, 800, Number.NaN)).toEqual({ left: 100, top: 100 });
  });
});
