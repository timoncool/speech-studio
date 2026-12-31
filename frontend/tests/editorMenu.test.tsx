import "./support/initialLanguage";
import { mockCopies } from "./support/mockCopies";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor, { type EditorModel } from "../src/components/speech/ProjectEditor";
import { api, type VoiceListing } from "../src/lib/api";
import { useEscapeLayer } from "../src/lib/escape";
import type { EngineCaps, SpeechProject } from "../src/lib/speech";
import { applyUiScale, UI_SCALE_EVENT } from "../src/lib/uiScale";
import { block, project, take } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import { mount } from "./support/mounted";

let model: EditorModel;
const higgs: EngineCaps = {
  id: "higgs", name: "Higgs", languages: ["ru"], params: [], seed_modes: [], tag_format: "[{value}]",
  tags: [["event", ["pause", "laughs"]]], sentence_tags: [], glued_tags: [], direction: false,
  direction_presets_only: false, clone: "voice", continuation: false, streaming: false,
  deterministic_seed: false, max_chars: 500, reads: { stress: false, yo: false, phonemes: false, accent: false },
  presets: [], needs_voice: true, ref_text_required: false, ref_max_secs: null, unavailable: null,
};
const engines: EngineCaps[] = [higgs, { ...higgs, id: "drama3", name: "Drama", tags: [["scope", ["slow"]]] }];
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(),
  useEngines: () => engines,
}));
const listing: VoiceListing = {
  voices: [{
    name: "new", audio: "new.wav", size: 4096, transcript: "one", photo: null, original: true,
    card: {
      gender: "female", age: "adult", lang: "ru", tags: [], source: "test", consent: "own",
      favorite: false, kind: "clone", transcript_auto: false, cleaned: false,
      variant_of: "", variant: "", license: "", rotate: false,
    },
  }],
  broken: [],
};
let versioned = false;
let studio: ReturnType<typeof createFakeStudio>;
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
vi.mock("../src/components/speech/EditorView", async importOriginal => {
  const view = await importOriginal<typeof import("../src/components/speech/EditorView")>();
  return { renderEditor(current: EditorModel) {
    model = current;
    return view.renderEditor(current);
  } };
});
vi.mock("../src/lib/voices", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/voices")>(),
  useVoices: () => ({ listing }),
  rememberVoice: vi.fn(),
}));
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: () => null }));
vi.mock("../src/components/speech/QualityReport", () => ({ QualityButton: () => null }));
vi.mock("../src/components/speech/Transport", () => ({ default: () => null }));

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(api, "voices").mockResolvedValue(listing);
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected HTTP"); }));
  versioned = false;
});
afterEach(() => {
  document.documentElement.style.zoom = "";
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const a = block("a", "one", [take(1)]);
const b = block("b", "two");
const c = block("c", "three");
const row = (id: string) => document.getElementById("block-" + id)!;
const menu = () => document.querySelector<HTMLElement>('[role="menu"]');
const items = () => Array.from(menu()!.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'));

async function open(book = project([a, b, c])) {
  studio = createFakeStudio({ book });
  await mount(<ProjectEditor pid="book" onBack={vi.fn()} />);
  return studio;
}

function key(target: Element, key: string, shiftKey = false) {
  const event = new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true });
  act(() => { target.dispatchEvent(event); });
  return event.defaultPrevented;
}

function mouse(target: Element, type = "contextmenu", options: MouseEventInit = {}) {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true, ...options });
  act(() => { target.dispatchEvent(event); });
  return event.defaultPrevented;
}

it("fits project actions below the wrapped toolbar at desktop zoom", async () => {
  await open();
  const trigger = document.querySelector<HTMLButtonElement>("[data-story-menu] button")!;
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 225, 300, 800));
  vi.stubGlobal("innerHeight", 800);
  applyUiScale(150);
  act(() => trigger.click());
  expect(menu()!.style.maxHeight).toBe("375px");
  expect(menu()!.classList.contains("overflow-y-auto")).toBe(true);
  applyUiScale(100);
  window.dispatchEvent(new Event(UI_SCALE_EVENT));
  expect(menu()!.style.maxHeight).toBe("567px");
});

it("opens at the keyboard row, skips disabled commands and returns focus on the top Escape", async () => {
  const close = vi.fn();
  function Lower() {
    useEscapeLayer(close, true, false);
    return null;
  }
  await mount(<Lower />);
  await open(project([b]));
  const target = row("b");
  vi.spyOn(target, "getBoundingClientRect").mockReturnValue(new DOMRect(45, 90, 300, 50));
  act(() => target.focus());
  expect(key(target, "F10", true)).toBe(true);
  expect(parseFloat(menu()!.style.top)).toBeGreaterThan(0);
  const enabled = items().filter(item => !item.disabled);
  expect(items().at(-1)!.disabled).toBe(true);
  expect(document.activeElement).toBe(enabled[0]);
  for (const [name, index] of [["ArrowUp", -1], ["ArrowDown", 0], ["End", -1], ["Home", 0]] as const) {
    key(document.activeElement!, name);
    expect(document.activeElement).toBe(enabled.at(index));
  }
  key(document.activeElement!, "Escape");
  expect(menu()).toBeNull();
  expect(close).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(target);
  key(target, "ContextMenu");
  key(document.activeElement!, "Tab");
  expect(menu()).toBeNull();
});

it("leaves native fields and selected text alone", async () => {
  await open();
  for (const field of row("a").querySelectorAll("textarea,input")) {
    expect(key(field, "ContextMenu")).toBe(false);
    expect(mouse(field)).toBe(false);
  }
  const selection = window.getSelection()!;
  selection.selectAllChildren(row("a"));
  try {
    expect(mouse(row("a"))).toBe(false);
    expect(key(row("a"), "F10", true)).toBe(false);
    expect(menu()).toBeNull();
  } finally { selection.removeAllRanges(); }
});

const tagCommand = () => items().at(-2)!;

it("inserts at the clicked row's last caret after blur and undoes only the tag", async () => {
  const prefix = "A\u{1F600}\r\n";
  const book = project([block("a", prefix + "one"), b]);
  await open(book);
  mouse(row("a"), "click");
  mouse(row("b"), "click", { ctrlKey: true });
  const area = row("a").querySelector("textarea")!;
  act(() => {
    area.focus();
    area.setSelectionRange(4, 4);
    row("a").focus();
  });
  mouse(row("a"));
  key(tagCommand(), "Enter");
  const select = menu()!.querySelector("select")!;
  expect(document.activeElement).toBe(select);
  expect(select.options).toHaveLength(2);
  act(() => {
    select.selectedIndex = 1;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  key(select, "Enter");
  expect(menu()).toBeNull();
  expect(model.blocks.map(x => x.text)).toEqual([prefix + "[laughs] one", "two"]);
  expect(document.activeElement).toBe(area);
  expect(area.selectionStart).toBe(13);
  await act(async () => model.undo());
  expect(model.project).toEqual(book);
  expect(model.canUndo).toBe(false);
});

it("uses the override for wrapping, restores focus on Escape and never borrows another row's selection", async () => {
  await open(project([{ ...a, engine: "drama3" }, b]));
  const area = row("a").querySelector("textarea")!;
  act(() => {
    area.focus();
    area.setSelectionRange(0, 2);
    row("a").focus();
  });
  key(row("a"), "F10", true);
  key(tagCommand(), " ");
  expect(menu()!.querySelector("select")!.options).toHaveLength(1);
  key(document.activeElement!, "Escape");
  expect(document.activeElement).toBe(row("a"));
  expect(model.canUndo).toBe(false);
  mouse(row("a"));
  mouse(tagCommand(), "click");
  mouse(tagCommand(), "click");
  expect(model.blocks[0].text).toBe("<slow>on</slow>e");
  expect([area.selectionStart, area.selectionEnd]).toEqual([6, 8]);
  mouse(row("b"));
  mouse(tagCommand(), "click");
  key(document.activeElement!, "Enter");
  expect(model.blocks[1].text).toBe("two [pause]");
});

it("disables protected, audio-only and unsupported targets and invalidates an open choice on external edits", async () => {
  await open(project([{ ...a, review: "approved" }, block("d", "", [take(2)]), { ...c, engine: "google" }, b]));
  for (const id of ["a", "d", "c"]) {
    mouse(row(id));
    expect(tagCommand().disabled).toBe(true);
    key(document.activeElement!, "Escape");
  }
  mouse(row("b"));
  mouse(tagCommand(), "click");
  await act(() => model.actions(b).setText("changed"));
  expect(tagCommand().disabled).toBe(true);
  expect(model.blocks[3].text).toBe("changed");
});

it("uses only surviving selected ids and drops the menu when its target disappears", async () => {
  versioned = true;
  const { resetProjectRevisions } = await import("../src/lib/api");
  resetProjectRevisions();
  mockCopies(() => studio);
  await open(project([a, b, c, block("d", "four")]));
  mouse(row("a"), "click");
  mouse(row("d"), "click", { shiftKey: true });
  mouse(row("b"), "click", { ctrlKey: true });
  mouse(row("c"));
  expect(model.selected).toEqual(["a", "c", "d"]);
  await studio.speechApi.put("book", project([a, b, c]));
  await act(async () => model.reload());
  await act(async () => { key(items()[2], "Enter"); });
  expect(model.blocks.map(x => x.text)).toEqual(["one", "one", "two", "three", "three"]);
  await act(async () => model.undo());
  expect(model.blocks.map(x => x.id)).toEqual(["a", "b", "c"]);
  mouse(row("b"));
  expect(model.selected).toEqual(["b"]);
  await act(async () => model.flushStrict());
  await studio.speechApi.put("book", project([a, c]));
  await act(async () => model.reload());
  expect(menu()).toBeNull();
  expect(row("b")).toBeNull();
});

it("bounds the scrolling menu at 150% and keeps a new focus owner", async () => {
  vi.stubGlobal("innerWidth", 375);
  vi.stubGlobal("innerHeight", 812);
  applyUiScale(150);
  await open();
  act(() => row("a").focus());
  mouse(row("a"), "contextmenu", { clientX: 374, clientY: 811 });
  const popup = menu()!;
  expect(parseFloat(popup.style.left) + parseFloat(popup.style.maxWidth)).toBeLessThanOrEqual(250);
  expect(parseFloat(popup.style.top) + parseFloat(popup.style.maxHeight)).toBeLessThanOrEqual(812 / 1.5);
  act(() => { popup.dispatchEvent(new Event("scroll")); });
  key(document.activeElement!, "End");
  expect(document.activeElement).toBe(items().at(-1));
  const field = row("c").querySelector("textarea")!;
  act(() => field.focus());
  act(() => { window.dispatchEvent(new Event(UI_SCALE_EVENT)); });
  expect(menu()).toBeNull();
  expect(document.activeElement).toBe(field);
});

it("uses Space once for review and never deletes the entire selection", async () => {
  await open();
  mouse(row("a"), "click");
  mouse(row("b"), "click", { metaKey: true });
  mouse(row("a"));
  const approve = items()[5];
  act(() => approve.focus());
  expect(key(approve, " ")).toBe(true);
  expect(model.blocks.map(x => x.review)).toEqual(["approved", undefined, undefined]);
  await act(async () => model.undo());
  expect(model.canUndo).toBe(false);
  mouse(row("c"), "click", { shiftKey: true });
  mouse(row("b"));
  expect(items().at(-1)!.disabled).toBe(true);
  key(document.activeElement!, "Delete");
  expect(model.blocks).toHaveLength(3);
  act(() => { window.dispatchEvent(new Event("scroll")); });
  expect(menu()).toBeNull();
});

it("applies a chapter choice once, excluding locked blocks and fully protected chapters", async () => {
  const book: SpeechProject = project([], { chapters: [
    { id: "one", title: "First", blocks: [a, b, { ...c, own_ref: { file: "ref", text: "", whole: true } }] },
    { id: "two", title: "Last", blocks: [{ ...a, id: "d", pinned: 1 }] },
  ] });
  await open(book);
  const pickers = document.querySelectorAll<HTMLInputElement>('section [role="combobox"]');
  expect(pickers).toHaveLength(1);
  act(() => pickers[0].focus());
  const choice = Array.from(document.querySelectorAll<HTMLElement>('[role="option"]')).find(el => el.textContent.includes("new"))!;
  await act(async () => choice.click());
  expect(model.blocks.map(x => x.voice)).toEqual(["new", "new", null, null]);
  await act(async () => model.undo());
  expect(model.project).toEqual(book);
  expect(model.canUndo).toBe(false);

  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.voices).mockImplementationOnce(async () => {
    await pending;
    return listing;
  });
  act(() => pickers[0].blur());
  act(() => pickers[0].focus());
  const delayed = Array.from(document.querySelectorAll<HTMLElement>('[role="option"]')).find(el => el.textContent.includes("new"))!;
  act(() => delayed.click());
  await act(() => model.edit(p => {
    p.chapters[0].blocks[1].engine = "google";
    return p;
  }));
  expect(document.querySelector('section [role="combobox"]')).toBeNull();
  await act(async () => finish());
  expect(model.blocks.map(x => x.voice)).toEqual([null, null, null, null]);
});

it.each([375, 1440])("adds a block from the main editor at width %i and undoes it", async width => {
  vi.stubGlobal("innerWidth", width);
  await open(project([block("a", "one", [take(1)], { speaker: "Reader" })]));
  const before = structuredClone(model.project!);
  const label = model.t("castActions.addBlock");
  const button = Array.from(document.querySelectorAll<HTMLButtonElement>("button")).find(b => b.textContent?.includes(label))!;
  expect(button).toBeTruthy();
  await act(async () => button.click());
  expect(model.project!.chapters[0].blocks).toHaveLength(2);
  expect(model.project!.chapters[0].blocks[1]).toEqual(expect.objectContaining({ speaker: "Reader", text: "", takes: [] }));
  expect(model.project!.chapters[0].blocks[0].takes).toEqual(before.chapters[0].blocks[0].takes);
  await act(async () => model.undo());
  expect(model.project!.chapters[0].blocks).toEqual(before.chapters[0].blocks);
});

it("adds the first block to a project without chapters", async () => {
  await open(project([], { chapters: [], cast: { Solo: "voice" } }));
  const label = model.t("castActions.addBlock");
  const button = Array.from(document.querySelectorAll<HTMLButtonElement>("button")).find(b => b.textContent?.includes(label))!;
  await act(async () => button.click());
  expect(model.project!.chapters).toHaveLength(1);
  expect(model.project!.chapters[0].blocks).toEqual([expect.objectContaining({ speaker: "Solo", text: "", takes: [] })]);
  await act(async () => model.undo());
  expect(model.project!.chapters).toEqual([]);
});

it("renames a cast role across chapters with real editor undo and preserves recordings", async () => {
  const first = block("a", "one", [take(1)], { speaker: "Reader", active: 1 });
  const second = block("b", "two", [take(2)], { speaker: "Reader" });
  const original = project([], { chapters: [{ id: "c1", title: "one", blocks: [first] }, { id: "c2", title: "two", blocks: [second] }], cast: { Reader: "new", Other: "other" }, cast_fx: { Reader: "phone" }, characters: { Reader: {} } });
  await open(original);
  const reader = document.querySelector('[title="Reader"]')!.closest<HTMLButtonElement>("button[aria-expanded]")!;
  await act(async () => reader.click());
  expect(reader.getAttribute("aria-expanded")).toBe("true");
  const renameLabel = model.t("castActions.renameRole", { role: "Reader" });
  const button = document.querySelector<HTMLButtonElement>('button[data-cast-action="Reader"]')!;
  expect(button.textContent).toBe(renameLabel);
  await act(async () => button.click());
  const input = document.querySelector<HTMLInputElement>(`input[value="Reader"]`)!;
  await act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "Narrator"); input.dispatchEvent(new Event("input", { bubbles: true })); });
  const save = Array.from(document.querySelectorAll<HTMLButtonElement>("button")).find(b => b.textContent === model.t("castActions.save"))!;
  await act(async () => save.click());
  expect(model.project!.chapters.map(c => c.blocks[0].speaker)).toEqual(["Narrator", "Narrator"]);
  expect(model.project!.cast).toEqual({ Narrator: "new", Other: "other" });
  expect(model.project!.chapters[0].blocks[0].takes).toEqual(first.takes);
  await act(async () => model.undo());
  expect(model.project!.chapters.map(c => c.blocks[0].speaker)).toEqual(["Reader", "Reader"]);
  expect(model.project!.cast).toEqual(original.cast);
  expect(model.project!.cast_fx).toEqual(original.cast_fx);
  expect(model.project!.chapters[0].blocks[0].takes).toEqual(first.takes);
});

it("uses the selected block's chapter and inserts immediately after it", async () => {
  const book = project([], { chapters: [
    { id: "first", title: "First", blocks: [block("a", "one"), block("b", "two", [], { speaker: "Reader" })] },
    { id: "second", title: "Second", blocks: [block("c", "three")] },
  ] });
  await open(book);
  await act(async () => model.setSelected(["b"]));
  const label = model.t("castActions.addBlock");
  const button = Array.from(document.querySelectorAll<HTMLButtonElement>("button")).find(b => b.textContent?.includes(label))!;
  await act(async () => button.click());
  expect(model.project!.chapters[0].blocks.map(b => b.id).slice(0, 2)).toEqual(["a", "b"]);
  expect(model.project!.chapters[0].blocks[2]).toEqual(expect.objectContaining({ speaker: "Reader", text: "", takes: [] }));
  expect(model.project!.chapters[1].blocks.map(b => b.id)).toEqual(["c"]);
  await act(async () => model.undo());
  expect(model.project!.chapters.map(c => c.blocks.map(b => b.id))).toEqual([["a", "b"], ["c"]]);
});

it("uses the last focused block when no block is selected", async () => {
  const first = block("a", "one");
  const last = block("b", "two", [], { speaker: "Second" });
  const book = project([], { chapters: [{ id: "first", title: "", blocks: [first] }, { id: "second", title: "", blocks: [last] }] });
  await open(book);
  await act(async () => model.actions(last).focus());
  expect(model.selected).toEqual([]);
  const button = Array.from(document.querySelectorAll<HTMLButtonElement>("button")).find(b => b.textContent?.includes(model.t("castActions.addBlock")))!;
  await act(async () => button.click());
  expect(model.project!.chapters[0].blocks.map(b => b.id)).toEqual(["a"]);
  expect(model.project!.chapters[1].blocks[1]).toEqual(expect.objectContaining({ speaker: "Second", text: "" }));
});
