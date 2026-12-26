import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

type Retention = typeof import("../src/lib/rowRetention");
let rows: Retention;
let unwatch: () => void;

const pointer = (type: "pointerdown" | "pointerup" | "pointercancel") => window.dispatchEvent(new Event(type));
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

beforeEach(async () => {
  vi.resetModules();
  rows = await import("../src/lib/rowRetention");
  unwatch = rows.watchRowRelease();
  document.body.innerHTML = "";
});

afterEach(() => unwatch());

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

  it("gives the row up after the task its click asked from, unless a new press starts first", async () => {
    const released: string[] = [];
    rows.scheduleRowRelease("b", () => released.push("b"));
    expect(released, "the click that asked for it is still being committed").toEqual([]);
    await tick();
    expect(released).toEqual(["b"]);
  });

  it("suspends a release asked for outside a press when a new press starts", async () => {
    const released: string[] = [];
    rows.scheduleRowRelease("a", () => released.push("a"));
    // The press starts before the deferred flush runs: the row must not leave under the held pointer.
    pointer("pointerdown");
    await tick();
    expect(released).toEqual([]);
    pointer("pointerup");
    await tick();
    expect(released).toEqual(["a"]);
  });

  it("keeps a release owed by an unfocused row through another press, and cancels it only explicitly", async () => {
    const released: string[] = [];
    pointer("pointerdown");
    rows.scheduleRowRelease("c", () => released.push("c"));
    // A second contact does not abandon the release the first interaction owes: it completes with a pointerup.
    pointer("pointerdown");
    pointer("pointerup");
    await tick();
    expect(released).toEqual(["c"]);

    pointer("pointerdown");
    rows.scheduleRowRelease("d", () => released.push("d"));
    rows.cancelRowRelease("d");
    pointer("pointerup");
    await tick();
    expect(released).toEqual(["c"]);
  });

  it("does not drain an armed flush when another press starts", async () => {
    const released: string[] = [];
    pointer("pointerdown");
    rows.scheduleRowRelease("a", () => released.push("a"));
    pointer("pointerup");
    // The zero-delay flush armed by that pointerup has not run yet: a new press must not let it release a row before this
    // press's own click lands.
    pointer("pointerdown");
    rows.scheduleRowRelease("b", () => released.push("b"));
    await tick();
    expect(released).toEqual([]);
    pointer("pointerup");
    await tick();
    expect(released).toEqual(["a", "b"]);
  });

  it("tells the row's own focus apart from its portaled panel", () => {
    document.body.innerHTML = `<ol><li id="block-a"><textarea aria-label="text"></textarea></li></ol><aside><div id="panel-a"><button type="button">x</button></div></aside>`;
    const area = document.querySelector("#block-a textarea") as HTMLTextAreaElement;
    const panel = document.getElementById("panel-a") as HTMLElement;
    rows.registerRowPanel("a", panel);
    area.focus();
    expect(rows.rowContainsFocus("a")).toBe(true);
    (panel.querySelector("button") as HTMLButtonElement).focus();
    expect(rows.rowContainsFocus("a"), "the panel is portaled out of the row's own subtree").toBe(false);
    expect(rows.rowHoldsFocus("a"), "but it is still the row's focus boundary").toBe(true);
    rows.registerRowPanel("a", null);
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
