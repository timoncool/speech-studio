import { describe, expect, it } from "vitest";
import { mergeRead } from "../src/lib/mergeRead";

const take = (n: number, cut: [number, number] | null = null) => ({ n, file: `t${n}.flac`, cut, text: "фраза" });
const block = (id: string, text: string, takes: ReturnType<typeof take>[] = [], pinned: string | null = null) => ({ id, text, takes, active: takes.length ? takes[0].n : null, pinned });
const project = (name: string, chapters: { id: string; blocks: ReturnType<typeof block>[] }[]) => ({ name, chapters, status: {} });

describe("a read merged into a locally edited document", () => {
  it("keeps a local rename and a job's new take", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("b1", "Привет.", [take(1)])] }]);
    const cur = { ...structuredClone(before), name: "Новая книга" };
    const read = project("Книга", [{ id: "c1", blocks: [block("b1", "Привет.", [take(1), take(2)])] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.name).toBe("Новая книга");
    expect(merged.chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
  });

  it("keeps a locally trimmed take while taking the job's new take", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("b1", "Привет.", [take(1)])] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks[0].takes[0].cut = [0.1, 0.9];
    const read = project("Книга", [{ id: "c1", blocks: [block("b1", "Привет.", [take(1), take(2)])] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks[0].takes).toHaveLength(2);
    expect(merged.chapters[0].blocks[0].takes[0].cut).toEqual([0.1, 0.9]);
  });

  it("keeps an explicit unpin, and a local deletion stays deleted", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("b1", "Привет.", [take(1)], "b1"), block("b2", "Пока.")] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks[0].pinned = null;
    cur.chapters[0].blocks = [cur.chapters[0].blocks[0]];
    const read = project("Книга", [{ id: "c1", blocks: [block("b1", "Привет.", [take(1), take(2)], "b1"), block("b2", "Пока.")] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["b1"]);
    expect(merged.chapters[0].blocks[0].pinned).toBeNull();
    expect(merged.chapters[0].blocks[0].takes).toHaveLength(2);
  });

  it("takes the job's rewritten chapters when the local edit is not about them", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("b1", "Привет.")] }]);
    const cur = { ...structuredClone(before), name: "Новая книга" };
    const read = project("Книга", [{ id: "c2", blocks: [block("b9", "Новая сцена."), block("b10", "Ответ.")] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.name).toBe("Новая книга");
    expect(merged.chapters[0].id).toBe("c2");
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["b9", "b10"]);
  });

  it("merges a Listening transcript the same way", () => {
    const before = { name: "Запись", lines: [{ id: "l1", text: "раз" }], speakers: {}, made: "" };
    const cur = { ...structuredClone(before), name: "Новая запись" };
    const read = { name: "Запись", lines: [{ id: "l1", text: "раз" }, { id: "l2", text: "два" }], speakers: { s1: "Голос" }, made: "done" };
    const merged = mergeRead(before, cur, read);
    expect(merged.name).toBe("Новая запись");
    expect(merged.lines.map((l) => l.id)).toEqual(["l1", "l2"]);
    expect(merged.made).toBe("done");
  });
  it("keeps a locally split block between the blocks it was split from", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз."), block("b", "Два.")] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks = [block("a", "Раз."), block("tail", "Ещё."), block("b", "Два.")];
    const read = project("Книга", [{ id: "c1", blocks: [block("a", "Раз."), block("b", "Два.")] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["a", "tail", "b"]);
  });

  it("keeps a local block order and takes the server's additions", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз."), block("b", "Два."), block("c", "Три.")] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks = [cur.chapters[0].blocks[2], cur.chapters[0].blocks[0], cur.chapters[0].blocks[1]];
    const read = project("Книга", [{ id: "c1", blocks: [block("a", "Раз."), block("b", "Два."), block("c", "Три."), block("d", "Четыре.")] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["c", "d", "a", "b"]);
  });

  it("merges a block the person moved to another chapter", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.", [take(1)])] }, { id: "c2", blocks: [block("b", "Два.")] }]);
    const cur = structuredClone(before);
    const moved = cur.chapters[0].blocks[0];
    cur.chapters[0].blocks = [];
    cur.chapters[1].blocks = [moved, cur.chapters[1].blocks[0]];
    const read = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.", [take(1), take(2)])] }, { id: "c2", blocks: [block("b", "Два.")] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual([]);
    expect(merged.chapters[1].blocks.map((b) => b.id)).toEqual(["a", "b"]);
    expect(merged.chapters[1].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
  });

  it("takes the server's order when the person did not reorder", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз."), block("b", "Два.")] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks[0].text = "Раз, правка.";
    const read = project("Книга", [{ id: "c1", blocks: [block("b", "Два."), block("a", "Раз.")] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["b", "a"]);
    expect(merged.chapters[0].blocks[1].text).toBe("Раз, правка.");
  });

  it("adds a local split once when the array was also reordered", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз."), block("b", "Два.")] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks = [cur.chapters[0].blocks[1], cur.chapters[0].blocks[0], block("tail", "Ещё.")];
    const read = project("Книга", [{ id: "c1", blocks: [block("a", "Раз."), block("b", "Два.")] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["b", "a", "tail"]);
  });

  it("follows a server move of a block while the person reordered the source chapter", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз."), block("b", "Два.")] }, { id: "c2", blocks: [block("c", "Три.")] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks = [cur.chapters[0].blocks[1], cur.chapters[0].blocks[0]];
    const read = project("Книга", [{ id: "c1", blocks: [block("b", "Два.")] }, { id: "c2", blocks: [block("c", "Три."), block("a", "Раз.")] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["b"]);
    expect(merged.chapters[1].blocks.map((b) => b.id)).toEqual(["c", "a"]);
  });

  it("places a block both sides moved into one destination", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.")] }, { id: "c2", blocks: [block("b", "Два.")] }, { id: "c3", blocks: [block("c", "Три.")] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks = [];
    cur.chapters[1].blocks = [cur.chapters[1].blocks[0], block("a", "Раз.")];
    const read = project("Книга", [{ id: "c1", blocks: [] }, { id: "c2", blocks: [block("b", "Два.")] }, { id: "c3", blocks: [block("c", "Три."), block("a", "Раз.")] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual([]);
    expect(merged.chapters[1].blocks.map((b) => b.id)).toEqual(["b"]);
    expect(merged.chapters[2].blocks.map((b) => b.id)).toEqual(["c", "a"]);
  });

  it("keeps two independent map entries the base omitted", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.")] }]) as Record<string, unknown>;
    const cur = { ...structuredClone(before), cast_fx: { Анна: "radio" } };
    const read = { ...structuredClone(before), cast_fx: { Олег: "phone" } };
    const merged = mergeRead(before, cur, read) as Record<string, unknown>;
    expect(merged.cast_fx).toEqual({ Анна: "radio", Олег: "phone" });
  });

  it("keeps a block a server rebuild left without the chapter the person moved it into", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.", [take(1)])] }, { id: "c2", blocks: [block("b", "Два.")] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks = [];
    cur.chapters[1].blocks = [cur.chapters[1].blocks[0], block("a", "Раз.", [take(1)])];
    const read = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.", [take(1), take(2)])] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters.map((c) => c.id)).toEqual(["c1"]);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["a"]);
    expect(merged.chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
  });

  it("drops a map entry the server removed while keeping the local addition", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.")] }]) as Record<string, unknown>;
    (before as Record<string, unknown>).cast_fx = { Олег: "phone" };
    const cur = { ...structuredClone(before), cast_fx: { Олег: "phone", Анна: "radio" } };
    const { cast_fx: _removed, ...without } = structuredClone(before) as Record<string, unknown>;
    void _removed;
    const read = without;
    const merged = mergeRead(before, cur, read) as Record<string, unknown>;
    expect(merged.cast_fx).toEqual({ Анна: "radio" });
  });

  it("keeps a block the person changed while the server dropped it", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.", [take(1)])] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks[0].text = "Раз, правка.";
    const read = project("Книга", [{ id: "c1", blocks: [] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["a"]);
    expect(merged.chapters[0].blocks[0].text).toBe("Раз, правка.");
  });

  it("merges a local edit of a block the server moved into a chapter the person did not touch", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.", [take(1)])] }, { id: "c2", blocks: [block("b", "Два.")] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks[0].takes[0].cut = [0.1, 0.5];
    const read = project("Книга", [{ id: "c1", blocks: [] }, { id: "c2", blocks: [block("b", "Два."), block("a", "Раз.", [take(1)])] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual([]);
    expect(merged.chapters[1].blocks.map((b) => b.id)).toEqual(["b", "a"]);
    expect(merged.chapters[1].blocks[1].takes[0].cut).toEqual([0.1, 0.5]);
  });

  it("rebases a save queued before a job's take over the job's answer", () => {
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.", [take(1)])] }]);
    const cur = { ...structuredClone(before), name: "Новая книга" };
    const read = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.", [take(1), take(2)])] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.name).toBe("Новая книга");
    expect(merged.chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
  });

  it("merges a retained block inside a chapter the server added anew", () => {
    // a rebuilt book keeps the block's id but gives its chapter a new id: the local trim of that block must survive
    const before = project("Книга", [{ id: "c1", blocks: [block("a", "Раз.", [take(1)])] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks[0].takes[0].cut = [0.1, 0.5];
    const read = project("Книга", [{ id: "c2", blocks: [block("a", "Раз.", [take(1)])] }]);
    const merged = mergeRead(before, cur, read);
    expect(merged.chapters.map((c) => c.id)).toEqual(["c2"]);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["a"]);
    expect(merged.chapters[0].blocks[0].takes[0].cut).toEqual([0.1, 0.5]);
  });

  it("keeps chapter and block identities separate when their ids collide", () => {
    const before = project("Book", [{ id: "same", blocks: [block("same", "Hello", [take(1)])] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks[0].text = "Changed locally";
    const read = project("Book", [{ id: "same", blocks: [block("same", "Hello", [take(1), take(2)])] }]);

    const merged = mergeRead(before, cur, read);
    expect(merged.chapters[0].blocks[0].text).toBe("Changed locally");
    expect(merged.chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
  });

  it("keeps a local split when the server rebuilt its chapter", () => {
    const before = project("Book", [{ id: "old", blocks: [block("b1", "Whole", [take(1)])] }]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks = [block("b1", "First", [take(1)]), block("b2", "Second")];
    const read = project("Book", [{ id: "rebuilt", blocks: [block("b1", "Whole", [take(1), take(2)])] }]);

    const merged = mergeRead(before, cur, read);
    expect(merged.chapters.map((chapter) => chapter.id)).toEqual(["rebuilt"]);
    expect(merged.chapters[0].blocks.map((entry) => entry.id)).toEqual(["b1", "b2"]);
    expect(merged.chapters[0].blocks[1].text).toBe("Second");
  });
});
