import "./support/initialLanguage";
import { mockCopies } from "./support/mockCopies";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor, { type EditorModel } from "../src/components/speech/ProjectEditor";
import { api, type VoiceListing } from "../src/lib/api";
import { useEscapeLayer } from "../src/lib/escape";
import type { SpeechProject } from "../src/lib/speech";
import { applyUiScale, UI_SCALE_EVENT } from "../src/lib/uiScale";
import { block, project, take } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import { mount } from "./support/mounted";

let model: EditorModel;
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
