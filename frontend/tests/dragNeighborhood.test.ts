import { describe, expect, it, vi } from "vitest";
import { createDragNeighborhood, dragNeighborhood, type DragNeighborhood } from "../src/components/speech/dragNeighborhood";

describe("visible drag neighbors", () => {
  const shown = ["a1", "a2", "a3", "a4", "b1", "b2", "b3", "b4"];

  it("unites overlapping neighborhoods across a chapter boundary", () => {
    expect(dragNeighborhood(shown, "a4", "b1")).toEqual(new Set(["a2", "a3", "a4", "b1", "b2", "b3"]));
    expect(dragNeighborhood(shown, "a3", "a3")).toEqual(new Set(["a1", "a2", "a3", "a4", "b1"]));
  });

  it("clips at the edges and skips only the missing anchors", () => {
    expect(dragNeighborhood(shown, "a1", null)).toEqual(new Set(["a1", "a2", "a3"]));
    expect(dragNeighborhood(shown, "missing", "b4")).toEqual(new Set(["b2", "b3", "b4"]));
    expect(dragNeighborhood(shown, "b4", "missing")).toEqual(new Set(["b2", "b3", "b4"]));
    expect(dragNeighborhood(shown, "missing", null).size).toBe(0);
    expect(dragNeighborhood([], "a1", "b4").size).toBe(0);
  });

  it("reads only the two windows of an indexed 4500-row book", () => {
    const ids = Array.from({ length: 4500 }, (_, i) => String(i));
    const index = new Map(ids.map((id, i) => [id, i]));
    const reads: string[] = [];
    const rows = new Proxy(ids, {
      get(target, key, receiver) {
        if (typeof key === "string" && /^\d+$/.test(key)) reads.push(key);
        return Reflect.get(target, key, receiver);
      },
    });
    const expected = new Set(["98", "99", "100", "101", "102", "4398", "4399", "4400", "4401", "4402"]);
    expect(dragNeighborhood(rows, "100", "4400", index)).toEqual(expected);
    expect(new Set(reads)).toEqual(expected);
    reads.length = 0;
    expect(dragNeighborhood(rows, "filtered", null, index).size).toBe(0);
    expect(reads).toHaveLength(0);
  });
});

describe("row-local subscriptions", () => {
  it("publishes the entire membership before notifying only the rows that entered or left", () => {
    const store: DragNeighborhood = createDragNeighborhood();
    const changes: string[] = [];
    const ids = ["a", "b", "c", "d"];
    for (const id of ids) {
      store.subscribe(id, () => changes.push(`${id}:${ids.filter(store.has).join("")}`));
    }
    store.set(new Set(["a", "b"]));
    store.set(new Set(["b", "a"]));
    expect(changes.sort()).toEqual(["a:ab", "b:ab"]);
    changes.length = 0;
    store.set(new Set(["b", "c"]));
    expect(changes.sort()).toEqual(["a:bc", "c:bc"]);
    changes.length = 0;
    store.set(new Set());
    store.set(new Set());
    expect(changes.sort()).toEqual(["b:", "c:"]);
  });

  it("notifies a shared callback once until its last subscription ends", () => {
    const store = createDragNeighborhood();
    const changed = vi.fn();
    const first = store.subscribe("a", changed);
    const second = store.subscribe("a", changed);
    store.set(new Set(["a"]));
    expect(changed).toHaveBeenCalledTimes(1);
    first();
    first();
    store.set(new Set());
    expect(changed).toHaveBeenCalledTimes(2);
    second();
    store.set(new Set(["a"]));
    expect(changed).toHaveBeenCalledTimes(2);
  });

  it("keeps other subscribers and a remounted row safe from stale cleanup", () => {
    const store = createDragNeighborhood();
    const first = vi.fn();
    const second = vi.fn();
    const removeFirst = store.subscribe("a", first);
    const removeSecond = store.subscribe("a", second);
    removeFirst();
    store.set(new Set(["a"]));
    expect(first).not.toHaveBeenCalled();
    expect(second).toHaveBeenCalledTimes(1);
    removeSecond();
    const removeNew = store.subscribe("a", first);
    removeFirst();
    removeSecond();
    store.set(new Set());
    expect(first).toHaveBeenCalledTimes(1);
    expect(second).toHaveBeenCalledTimes(1);
    removeNew();
    store.set(new Set(["a"]));
    expect(first).toHaveBeenCalledTimes(1);
  });
});
