import "./support/initialLanguage";
import { mockCopies } from "./support/mockCopies";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { block, project, take, settings } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import ProjectEditor, { type EditorModel } from "../src/components/speech/ProjectEditor";
import { api } from "../src/lib/api";
import { chapterVoiceEngine, chapterVoiceMixed, chapterVoiceOf, duplicateBlocks, setChapterVoice } from "../src/lib/blockEdits";
import type { SpeechProject } from "../src/lib/speech";
import { UI_SCALE_EVENT } from "../src/lib/uiScale";

let versioned = false;
let studio: ReturnType<typeof createFakeStudio>;
let model: EditorModel;
vi.mock("../src/lib/speech", async importOriginal => {
  const original = await importOriginal<typeof import("../src/lib/speech")>();
  return { ...original, speechApi: {
    ...original.speechApi,
    get: (pid: string) => versioned ? original.speechApi.get(pid) : studio.speechApi.get(pid),
    put: (pid: string, value: SpeechProject, base?: number) => versioned
      ? original.speechApi.put(pid, value, base) : studio.speechApi.put(pid, value, base),
    engines: async () => ({ engines: [] }),
  } };
});
vi.mock("../src/lib/voices", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/voices")>(),
  useVoices: () => ({ listing: null }),
}));
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: () => null }));
vi.mock("../src/components/speech/EditorView", () => ({
  renderEditor: (current: EditorModel) => {
    model = current;
    return <>
      {current.blocks.map(b => <button key={b.id} data-row={b.id}
        onClick={e => current.actions(b).select(e.shiftKey, e.ctrlKey)}
        onContextMenu={() => current.actions(b).menu(10, 10)} />)}
      {current.menu && <div role="menu" ref={current.menuRef}>
        <button role="menuitem" onClick={() => {
          current.setMenu(null);
          current.cloneChosen(current.menuIds());
        }} />
      </div>}
    </>;
  },
}));

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected HTTP"); }));
  versioned = false;
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function openEditor(book: SpeechProject) {
  studio = createFakeStudio({ book });
  const { container } = await mount(<ProjectEditor pid="book" onBack={vi.fn()} />);
  expect(model.project).toEqual(book);
  return container;
}

const source = block("a", "A\u{1F600} B", [take(1)], {
  voice: "v", direction: "soft", params: settings().params, lang: "fr", fx: "phone",
  note: "old", marker: "red", word_notes: [{ quote: "B", note: "old", marker: "" }],
  ab: [{ sides: [{ engine: "higgs", take: 1, voice: null }], picked: 0 }],
  error: { key: "k", text: "old" }, mix: { gain_db: 1, fade_in: 0, fade_out: 0 },
  cut_previous: true, pause_ms: 400,
});

it("splits only at a complete character and detaches the tail from the recording", async () => {
  await openEditor(project([source]));
  for (const pos of [0, 2, 4.5, source.text.length]) {
    await act(() => model.actions(model.blocks[0]).split(pos));
    expect(model.canUndo).toBe(false);
  }
  await act(() => model.actions(model.blocks[0]).split(3));
  const [head, tail] = model.blocks;
  expect(head).toMatchObject({ text: "A\u{1F600}", takes: source.takes, active: 1, pause_ms: null });
  expect(tail.id).not.toBe(source.id);
  expect(tail).toMatchObject({ text: "B", voice: "v", direction: "soft", params: source.params,
    lang: "fr", fx: "phone", takes: [], active: null, pinned: null, error: null, word_notes: [], pause_ms: 400 });
  expect([tail.ab, tail.mix, tail.cut_previous]).toEqual([undefined, undefined, undefined]);
});

it("does not split approved, pinned or timed blocks", async () => {
  const book = project([
    { ...source, review: "approved", approved_take: 1 },
    { ...source, id: "b", pinned: 1 },
    { ...source, id: "c", start: 0, end: 2 },
  ]);
  await openEditor(book);
  for (const b of model.blocks) await act(() => model.actions(b).split(1));
  expect(model.project).toEqual(book);
  expect(model.canUndo).toBe(false);
});

it("clones a Ctrl/Shift selection across chapters in one undo step", async () => {
  versioned = true;
  const { resetProjectRevisions } = await import("../src/lib/api");
  resetProjectRevisions();
  mockCopies(() => studio);
  const original = { ...source, review: "approved" as const, approved_take: 1, approved_take_inferred: true,
    pinned: 1, start: 0, end: 2, own_ref: { file: "a.wav", text: "a", whole: true } };
  const book = project([], { chapters: [
    { id: "one", title: "", blocks: [original, block("b", "two")] },
    { id: "two", title: "", blocks: [block("c", "three"), block("d", "four")] },
  ] });
  const container = await openEditor(book);
  const row = (id: string) => container.querySelector<HTMLButtonElement>(`[data-row="${id}"]`)!;
  await act(() => row("a").click());
  await act(() => { row("c").dispatchEvent(new MouseEvent("click", { bubbles: true, shiftKey: true })); });
  expect(model.selected).toEqual(["a", "b", "c"]);
  await act(() => { row("b").dispatchEvent(new MouseEvent("click", { bubbles: true, ctrlKey: true })); });
  await act(() => { row("a").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true })); });
  expect(model.menuIds()).toEqual(["a", "c"]);
  await act(async () => container.querySelector<HTMLButtonElement>('[role="menuitem"]')!.click());
  const cloned = model.project;
  expect(model.selected).toEqual([model.blocks[1].id, model.blocks[4].id]);
  expect(new Set(model.blocks.map(b => b.id)).size).toBe(6);
  expect(model.blocks[0]).toEqual(original);
  const copy = model.blocks[1];
  expect(copy).toMatchObject({ takes: [], active: null, pinned: null, error: null, word_notes: [],
    note: "", marker: "", start: null, end: null, direction: "soft", voice: "v" });
  for (const value of [copy.review, copy.approved_take, copy.approved_take_inferred, copy.ab,
    copy.mix, copy.cut_previous, copy.own_ref]) expect(value).toBeUndefined();
  await act(async () => model.undo());
  expect(model.project).toEqual(book);
  await act(async () => model.redo());
  expect(model.project).toEqual(cloned);
});

it("keeps internal scrolling, restores focus on outside scroll, resize and zoom", async () => {
  const container = await openEditor(project([source]));
  const row = container.querySelector("button")!;
  row.focus();
  for (const event of ["scroll", "resize", UI_SCALE_EVENT]) {
    await act(() => model.actions(source).menu(20, 20));
    const menu = model.menuRef.current!;
    await act(() => { menu.dispatchEvent(new Event("scroll")); });
    expect(model.menuRef.current).toBe(menu);
    await act(() => { window.dispatchEvent(new Event(event)); });
    expect(model.menu).toBeNull();
    expect(document.activeElement).toBe(row);
  }
});

it("drops a vanished menu target and refuses deletion of the last block", async () => {
  await openEditor(project([source, block("b", "two")]));
  await act(() => model.actions(source).menu(10, 10));
  await studio.speechApi.put("book", project([block("b", "two")]));
  await act(async () => model.reload());
  expect(model.menu).toBeNull();
  await act(() => model.actions(model.blocks[0]).select(false, false));
  await act(() => model.deleteChosen(model.selected));
  expect(model.selected).toEqual(["b"]);
  expect(model.canUndo).toBe(false);
});

it("ignores unselected ids and never approves a replacement recording", async () => {
  await openEditor(project([source, block("b", "two", [take(1)])]));
  await act(() => model.actions(source).select(false, false));
  await act(() => {
    model.edit(p => {
      p.chapters[0].blocks[0].takes = [take(1, { file: "other.wav" })];
      return p;
    });
    model.markReview(["a", "b"], "approved");
  });
  expect(model.blocks.map(b => b.review)).toEqual([undefined, undefined]);
  await act(() => model.markReview(["a", "b"], "approved"));
  expect(model.blocks[0]).toMatchObject({ active: 1, review: "approved", approved_take: 1 });
  expect(model.blocks[1].review).toBeUndefined();
  await act(() => model.deleteChosen(["a", "b", "gone"]));
  expect(model.blocks.map(b => b.id)).toEqual(["b"]);
});

it("retains the inserted row through a filter and uses it as the range anchor", async () => {
  await openEditor(project([source, block("b", "match"), block("c", "match")]));
  await act(() => model.setFilterQuery("match"));
  await act(() => model.addNear("b", "above"));
  const inserted = model.blocks[1].id;
  expect(model.shownBlocks.map(b => b.id)).toEqual([inserted, "b", "c"]);
  await act(() => model.actions(model.blocks[3]).select(true, false));
  expect(model.selected).toEqual([inserted, "b", "c"]);
});

it("changes only editable overrides and leaves cast and recordings alone", () => {
  const book = project([source, { ...source, id: "b", pinned: 1 },
    { ...source, id: "c", review: "approved", approved_take: 1 },
    { ...source, id: "d", own_ref: { file: "file", whole: false, text: "" } },
  ], { cast: { Анна: "cast" } });
  const chapter = book.chapters[0];
  const before = structuredClone(chapter.blocks);
  expect(chapterVoiceOf(chapter)).toBe("v");
  expect(chapterVoiceMixed(chapter)).toBe(false);
  expect(setChapterVoice(chapter, "v")).toBe(0);
  expect(setChapterVoice(chapter, "  ")).toBe(0);
  expect(chapter.blocks).toEqual(before);
  expect(setChapterVoice(chapter, null)).toBe(1);
  expect(chapterVoiceMixed(chapter)).toBe(true);
  expect(chapter.blocks).toEqual([{ ...before[0], voice: null }, ...before.slice(1)]);
  expect(book.cast).toEqual({ Анна: "cast" });
});

it("checks a picker choice against the available voices and the current effective engine", () => {
  const book = project([source, block("b", "two")]);
  const chapter = book.chapters[0];
  const context = { project: book, engine: "higgs", available: new Set(["new"]) };
  expect(setChapterVoice(chapter, "missing", context)).toBe(0);
  expect(setChapterVoice(chapter, "new", { ...context, available: null })).toBe(0);
  expect(chapter.blocks[0].voice).toBe("v");
  expect(setChapterVoice(chapter, "new", context)).toBe(2);
  book.cast_engines = { Анна: "google" };
  expect(setChapterVoice(chapter, null, context)).toBe(0);
  expect(chapterVoiceOf(chapter)).toBe("new");
});

it("rejects one voice, cloud and mixed engines", () => {
  const book = project([source, block("b", "two")]);
  const chapter = book.chapters[0];
  book.settings.one_voice = true;
  expect(chapterVoiceEngine(book, chapter)).toBeNull();
  book.settings.one_voice = false;
  chapter.blocks[1].engine = "google";
  expect(chapterVoiceEngine(book, chapter)).toBeNull();
  book.settings.engine = "google";
  expect(chapterVoiceEngine(book, chapter)).toBeNull();
});

it("rejects duplicate ids without partially changing the book", () => {
  const book = project([source, block("b", "two")]);
  const before = structuredClone(book);
  expect(() => duplicateBlocks(book, ["a", "b"], () => "same")).toThrow();
  expect(book).toEqual(before);
});
