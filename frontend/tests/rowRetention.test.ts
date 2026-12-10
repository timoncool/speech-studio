import { beforeEach, describe, expect, it, vi } from "vitest";

type Retention = typeof import("../src/lib/rowRetention");
let rows: Retention;

const pointer = (type: "pointerdown" | "pointerup" | "pointercancel") => window.dispatchEvent(new Event(type));
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

beforeEach(async () => {
  vi.resetModules();
  rows = await import("../src/lib/rowRetention");
  rows.watchRowRelease();
  document.body.innerHTML = "";
});

describe("a row's deferred release", () => {
  it("waits for the pointer press that moved the focus", async () => {
    const released: string[] = [];
    pointer("pointerdown");
    rows.scheduleRowRelease("a", () => released.push("a"));
    expect(released).toEqual([]);
    pointer("pointerup");
    expect(released, "the row stays while the click of this press lands").toEqual([]);
    await tick();
    expect(released).toEqual(["a"]);
  });

  it("gives the row up at once when no press is in flight", () => {
    const released: string[] = [];
    rows.scheduleRowRelease("b", () => released.push("b"));
    expect(released).toEqual(["b"]);
  });

  it("cancels an older pending release from a new press or an explicit cancel", async () => {
    const released: string[] = [];
    pointer("pointerdown");
    rows.scheduleRowRelease("c", () => released.push("c"));
    pointer("pointerdown");
    pointer("pointerup");
    await tick();
    expect(released).toEqual([]);

    pointer("pointerdown");
    rows.scheduleRowRelease("d", () => released.push("d"));
    rows.cancelRowRelease("d");
    pointer("pointerup");
    await tick();
    expect(released).toEqual([]);
  });

  it("knows whether the row or its portaled panel holds the focus", () => {
    document.body.innerHTML = `<ol><li id="block-a"><textarea aria-label="text"></textarea></li></ol><aside><div id="panel-a"><button type="button">x</button></div></aside>`;
    const area = document.querySelector("#block-a textarea") as HTMLTextAreaElement;
    area.focus();
    expect(rows.rowHoldsFocus("a")).toBe(true);
    area.blur();
    expect(rows.rowHoldsFocus("a")).toBe(false);
    const panel = document.getElementById("panel-a") as HTMLElement;
    rows.registerRowPanel("a", panel);
    (panel.querySelector("button") as HTMLButtonElement).focus();
    expect(rows.rowHoldsFocus("a"), "the panel is the row's focus boundary").toBe(true);
    rows.registerRowPanel("a", null);
    expect(rows.rowHoldsFocus("a")).toBe(false);
  });

  it("prunes retained ids whose blocks are gone", () => {
    const alive = new Set(["b", "c"]);
    expect(rows.retainedAlive(["a", "b"], alive)).toEqual(["b"]);
    const kept = ["b", "c"];
    expect(rows.retainedAlive(kept, alive), "an unchanged list keeps its identity").toBe(kept);
  });
});
