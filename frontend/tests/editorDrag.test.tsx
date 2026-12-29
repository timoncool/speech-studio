// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import { api } from "../src/lib/api";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import type {} from "../src/locales/additions/fk003";
import { block, project } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key } }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
vi.mock("../src/lib/speech", async (original) => {
  const speech = await original<typeof import("../src/lib/speech")>();
  return { ...speech, speechApi: { ...speech.speechApi, get: vi.fn(), put: vi.fn() } };
});
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: vi.fn() }));
vi.mock("../src/lib/editorBridge", () => ({ usePublishEditor: vi.fn() }));
vi.mock("../src/lib/engines", async (original) => ({
  ...await original<typeof import("../src/lib/engines")>(), useEngines: () => [],
}));
vi.mock("../src/lib/voices", async (original) => ({
  ...await original<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/components/speech/QualityReport", () => ({ QualityButton: () => null }));

const watched = new Map<Element, IntersectionObserverCallback>();
class Observer {
  private callback: IntersectionObserverCallback;
  constructor(callback: IntersectionObserverCallback) { this.callback = callback; }
  observe(node: Element) { watched.set(node, this.callback); }
  unobserve(node: Element) { watched.delete(node); }
}

const originalHits = Object.getOwnPropertyDescriptor(document, "elementsFromPoint");
const hits = vi.fn<(x: number, y: number) => Element[]>();
beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  vi.stubGlobal("IntersectionObserver", Observer);
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected request"); }));
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  Object.defineProperty(document, "elementsFromPoint", { configurable: true, value: hits });
});

afterEach(() => {
  hits.mockReset();
  if (originalHits) Object.defineProperty(document, "elementsFromPoint", originalHits);
  else Reflect.deleteProperty(document, "elementsFromPoint");
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const row = (id: number) => document.getElementById(`block-${id}`)!;
const handle = (id: number) => row(id).querySelector<HTMLButtonElement>('[aria-label="speech.drag"]')!;
const check = (id: number) => row(id).querySelector<HTMLInputElement>('[aria-label="speech.selectBlock"]')!;
const undo = () => document.querySelector<HTMLButtonElement>('[aria-label="speech.undo"]')!;
const redo = () => document.querySelector<HTMLButtonElement>('[aria-label="speech.redo"]')!;
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const book = (size: number) => project(Array.from({ length: size }, (_, i) => block(String(i), `text ${i}`)));
const order = (value: SpeechProject) => value.chapters.map(c => c.blocks.map(b => Number(b.id)));

function intersect(id: number, isIntersecting: boolean) {
  const target = row(id);
  const callback = watched.get(target)!;
  const rootBounds = new DOMRect(0, 0, 800, 600);
  const boundingClientRect = new DOMRect(20, isIntersecting ? 80 : -80, 700, 60);
  const entry: IntersectionObserverEntry = {
    target, isIntersecting, rootBounds, boundingClientRect,
    intersectionRect: isIntersecting ? boundingClientRect : new DOMRect(),
    intersectionRatio: isIntersecting ? 1 : 0,
    time: performance.now(),
  };
  act(() => callback([entry], {} as IntersectionObserver));
}

function pointer(type: string, clientY: number, target: EventTarget = document) {
  act(() => {
    target.dispatchEvent(new PointerEvent(type, {
      pointerId: 7, isPrimary: true, button: 0, clientX: 120, clientY, bubbles: true, cancelable: true,
    }));
  });
}

function start(id: number, y: number) {
  pointer("pointerdown", y, handle(id));
  pointer("pointermove", y + 6);
  expect(handle(id).getAttribute("aria-pressed")).toBe("true");
}

function input(field: HTMLInputElement | HTMLTextAreaElement, text: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, text);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function editor(initial: SpeechProject) {
  const studio = createFakeStudio({ book: initial, other: initial });
  vi.mocked(speechApi.get).mockImplementation(studio.speechApi.get);
  vi.mocked(speechApi.put).mockImplementation(studio.speechApi.put);
  const view = await mount(<ProjectEditor pid="book" onBack={vi.fn()} />);
  const list = view.container.querySelector<HTMLElement>("[data-block-scroll]")!;
  list.style.overflowY = "auto";
  Object.defineProperties(list, {
    clientHeight: { value: 600 }, clientWidth: { value: 800 },
    scrollHeight: { value: 300000 }, scrollWidth: { value: 800 },
  });
  const positions = new Map<number, [number, number]>();
  const measured = { cold: 0, live: 0 };
  const original = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this === list) return new DOMRect(0, 0, 800, 600);
    if (!this.id.startsWith("block-")) return original.call(this);
    if (this.hasAttribute("data-cold-block")) measured.cold++;
    else measured.live++;
    const id = Number(this.id.slice(6));
    const [top, height] = positions.get(id) ?? [80 + id * 60, 60];
    return new DOMRect(20, top - list.scrollTop, 700, height);
  });
  hits.mockReturnValue([list]);
  const writes = () => studio.calls.filter(call => call.method === "put").map(call => call.project);
  return { ...view, writes, list, positions, measured };
}

it("drags across 4500 slots after scroll, using the original edge grab and the newly mounted target", async () => {
  const { list, positions, measured, writes, unmount } = await editor(book(4500));
  expect(watched.size).toBe(4500);
  expect(list.querySelectorAll("[data-cold-block]")).toHaveLength(4500);
  list.scrollTop = 6000;
  positions.set(100, [6080, 180]);
  for (const id of [101, 102]) positions.set(id, [6080 + (id - 100) * 60 + 120, 60]);
  intersect(100, true);
  const slot = row(4400);
  measured.live = measured.cold = 0;
  start(100, 85);
  expect(list.querySelectorAll("textarea")).toHaveLength(5);
  intersect(100, false);
  act(() => {
    list.scrollTop = 4400 * 60 + 80 - 300;
    list.dispatchEvent(new Event("scroll"));
  });
  expect(slot.hasAttribute("data-cold-block")).toBe(true);
  intersect(4400, true);
  expect(slot.isConnected).toBe(false);
  pointer("pointermove", 245);
  expect(list.querySelectorAll("textarea")).toHaveLength(10);
  expect(handle(4398)).not.toBeNull();
  expect(handle(4402)).not.toBeNull();
  hits.mockReturnValue([row(100), row(4399), list]);
  pointer("pointerup", 245);
  expect(hits).toHaveBeenCalledWith(120, 245);
  expect(measured.cold).toBe(0);
  expect(measured.live).toBeGreaterThan(0);
  expect(measured.live).toBeLessThan(250);
  await advance(600);
  expect(writes()).toHaveLength(1);
  expect(order(writes()[0])[0].slice(4398, 4402)).toEqual([4399, 4400, 100, 4401]);
  expect(list.querySelectorAll("textarea")).toHaveLength(1);
  await unmount();
  expect(watched.size).toBe(0);
}, 20000);

it("keeps live input through cancellation and rejects a drop into the selection without saving or undo", async () => {
  const { writes, list } = await editor(book(210));
  for (const id of [0, 1, 5]) intersect(id, true);
  act(() => check(0).click());
  act(() => check(5).click());
  const draft = row(1).querySelector("textarea")!;
  act(() => draft.focus());
  input(draft, "new draft");
  draft.setSelectionRange(1, 4);
  start(0, 110);
  intersect(1, false);
  pointer("pointermove", 410);
  expect(handle(7)).not.toBeNull();
  pointer("pointercancel", 410);
  expect(list.querySelectorAll("textarea")).toHaveLength(3);
  expect(row(1).querySelector("textarea")).toBe(draft);
  expect(document.activeElement).toBe(draft);
  expect([draft.value, draft.selectionStart, draft.selectionEnd]).toEqual(["new draft", 1, 4]);
  await advance(1200);
  expect(writes()).toHaveLength(1);
  expect(writes()[0].chapters[0].blocks[1].text).toBe("new draft");
  start(0, 110);
  pointer("pointermove", 410);
  hits.mockReturnValue([row(5), list]);
  pointer("pointerup", 410);
  expect(hits).toHaveBeenCalledWith(120, 410);
  await advance(600);
  expect(writes()).toHaveLength(1);
  expect(check(0).checked && check(5).checked).toBe(true);
  await act(async () => undo().click());
  expect(undo().disabled).toBe(true);
  expect(draft.value).toBe("text 1");
});

it.each(["stale geometry", "cold hit", "outside release"])("rejects %s without recording an edit", async reason => {
  const { writes, list, positions } = await editor(book(210));
  intersect(0, true);
  intersect(5, true);
  start(0, 110);
  pointer("pointermove", 410);
  expect(handle(7)).not.toBeNull();
  if (reason === "stale geometry") positions.set(5, [490, 60]);
  hits.mockReturnValue([row(0), reason === "cold hit" ? row(8) : row(5), list]);
  pointer("pointerup", reason === "outside release" ? 650 : 410);
  if (reason === "cold hit") expect(hits).toHaveBeenCalledWith(120, 410);
  await advance(600);
  expect(undo().disabled).toBe(true);
  expect(writes()).toHaveLength(0);
  expect(row(0).querySelector("textarea")!.value).toBe("text 0");
});

it("does not retarget or remove the remaining selection when a reload removes the hovered row", async () => {
  const { writes } = await editor(book(6));
  for (const id of [0, 2, 3]) act(() => check(id).click());
  start(0, 110);
  pointer("pointermove", 350);
  expect(document.body.textContent).toContain("speech.dragOver");
  const changed = book(6);
  changed.chapters[0].blocks.splice(3, 2);
  vi.mocked(speechApi.get).mockResolvedValueOnce(changed);
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "book" } }));
  });
  expect(row(4)).toBeNull();
  pointer("pointerup", 350);
  await advance(600);
  expect(writes()).toHaveLength(0);
  expect(undo().disabled).toBe(true);
  expect([0, 1, 2, 5].map(id => check(id).checked)).toEqual([true, false, true, false]);
  expect(row(2).querySelector("textarea")!.value).toBe("text 2");
});

it("moves a non-contiguous selection across filtered chapters in one undoable edit", async () => {
  const initial = book(210);
  const visible = [0, 3, 5, 7, 9, 11, 13, 15, 17];
  for (const id of visible) initial.chapters[0].blocks[id].text = "match";
  initial.chapters.push({ id: "next", title: "Next", blocks: initial.chapters[0].blocks.splice(4) });
  const { list, positions, writes } = await editor(initial);
  for (const id of [2, 0]) {
    intersect(id, true);
    act(() => check(id).click());
  }
  input(list.querySelector<HTMLInputElement>('[aria-label="speech.filterSearch"]')!, "match");
  expect(row(2)).toBeNull();
  visible.forEach((id, i) => positions.set(id, [80 + i * 60, 60]));
  intersect(11, true);
  start(0, 110);
  expect(handle(5)).not.toBeNull();
  pointer("pointermove", 410);
  expect(handle(15)).not.toBeNull();
  expect(row(17).hasAttribute("data-cold-block")).toBe(true);
  hits.mockReturnValue([row(11), list]);
  pointer("pointerup", 410);
  await advance(600);
  const [first, second] = order(initial);
  const moved = [[1, 3], [...second.slice(0, 8), 0, 2, ...second.slice(8)]];
  expect(writes().map(order)).toEqual([moved]);
  await act(async () => undo().click());
  expect(undo().disabled).toBe(true);
  await act(async () => redo().click());
  expect(redo().disabled).toBe(true);
  expect(writes().map(order)).toEqual([moved, [first, second], moved]);
});

it("uses the keyboard sensor and announcements without pointer hit testing", async () => {
  const { writes } = await editor(book(210));
  intersect(1, true);
  const grip = handle(1);
  act(() => grip.focus());
  function key(code: string) {
    act(() => { grip.dispatchEvent(new KeyboardEvent("keydown", { code, bubbles: true, cancelable: true })); });
  }
  key("Space");
  await advance(1);
  expect(handle(2)).not.toBeNull();
  key("ArrowDown");
  expect(handle(4)).not.toBeNull();
  key("Space");
  expect(document.body.textContent).toContain("speech.dragDropped");
  expect(hits).not.toHaveBeenCalled();
  await advance(600);
  expect(writes()).toHaveLength(1);
  expect(order(writes()[0])[0].slice(0, 4)).toEqual([0, 2, 1, 3]);
});

it("clears an active drag when the project changes even if the ids match", async () => {
  const { writes, rerender } = await editor(book(210));
  intersect(0, true);
  start(0, 110);
  pointer("pointermove", 170);
  expect(handle(3)).not.toBeNull();
  await rerender(<ProjectEditor pid="other" onBack={vi.fn()} />);
  expect(row(3).hasAttribute("data-cold-block")).toBe(true);
  pointer("pointerup", 170);
  await advance(600);
  expect(writes()).toHaveLength(0);
});
