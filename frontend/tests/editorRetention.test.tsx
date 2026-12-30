// @vitest-environment happy-dom
import { act, Profiler } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import { api } from "../src/lib/api";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { speechApi } from "../src/lib/speech";
import { langName } from "../src/lib/voices";
import type {} from "../src/locales/additions/fk003";
import { block, project, take } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({
  default: { language: "en", t: (key: string) => key },
  DUB_LANGS: [{ code: "ru", name: "Русский" }],
}));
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
vi.mock("@dnd-kit/sortable", async (original) => ({
  ...await original<typeof import("@dnd-kit/sortable")>(), useSortable: () => ({ transform: null }),
}));

it("retains the voice language catalogue with the editor translation stub", () => {
  expect(langName("ru")).toBe("Русский");
  expect(langName("zz")).toBe("ZZ");
});

const created: FakeAudio[] = [];
const played: FakeAudio[] = [];
class FakeAudio extends EventTarget {
  currentTime = 0;
  duration = 2;
  paused = true;
  onended: (() => void) | null = null;
  readonly src: string;
  constructor(src: string) {
    super();
    this.src = src;
    created.push(this);
  }
  play() {
    this.paused = false;
    played.push(this);
    return Promise.resolve();
  }
  pause() { this.paused = true; }
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  const matchMedia = window.matchMedia.bind(window);
  vi.spyOn(window, "matchMedia").mockImplementation(query => {
    const media = matchMedia(query);
    if (query === "(min-width: 1280px)") Object.defineProperty(media, "matches", { value: true });
    return media;
  });
  vi.stubGlobal("Audio", FakeAudio);
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected request"); }));
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "job" });
  vi.spyOn(speechApi, "takeUrl").mockImplementation((_pid, file) => file);
  created.length = 0;
  played.length = 0;
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function book(size = 20) {
  return project([
    block("a", "draft"),
    block("b", "next B", [take(1), take(2)], { active: 2 }),
    block("c", "next C", [take(3)]),
    ...Array.from({ length: size - 3 }, (_, index) => block(String(index), "other")),
  ], { status: { b: { state: "ready", key: "k2" }, c: { state: "ready", key: "k3" } } });
}

const row = (id: string) => document.getElementById(`block-${id}`)!;
const field = (id: string) => row(id).querySelector("textarea")!;
const side = () => document.querySelector<HTMLElement>('aside[aria-label="speech.blockPanel"]')!;
const toggle = (id: string) => row(id).querySelector<HTMLButtonElement>('[aria-label="speech.blockPanel"]')!;
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const repairButton = (id = "b") => row(id).querySelector<HTMLButtonElement>('[aria-label="speech.fragmentRevoice"]')!;
const importFile = () => side().querySelector<HTMLInputElement>('input[accept="audio/*,video/*"]')!;
const acceptCloning = () => vi.spyOn(api, "capabilities").mockResolvedValue({
  device: "cpu", tts_quant: "Q8", asr_model: "whisper", asr_label: "Whisper", ffmpeg: true,
  languages: ["en"], voice_modes: ["clone"], selection: { clone_terms_ok: "1" },
});

function recordedBook(name: string, pinned = false) {
  const result = book();
  const line = result.chapters[0].blocks[1];
  line.own_ref = { file: name, text: line.text, whole: false };
  const fresh = { ...take(4), text: line.text, source: "own", file: name + ".wav", cut: [0, 0.9] as [number, number] };
  line.takes.push(fresh);
  if (pinned) line.pinned = line.active;
  else line.active = fresh.n;
  return result;
}

function beginImport(keep: boolean) {
  const file = new File(["recording"], "speech.wav");
  const input = importFile();
  const box = Array.from(side().querySelectorAll("label")).find(x => x.textContent?.includes("speech.ownRefKeep"))!
    .querySelector<HTMLInputElement>("input")!;
  if (box.checked !== keep) act(() => box.click());
  Object.defineProperty(input, "files", { configurable: true, value: [file] });
  return () => input.dispatchEvent(new Event("change", { bubbles: true }));
}

it.each([true, false])("guards the real row through multipart and committed refresh (keep=%s)", async keep => {
  await editor();
  acceptCloning();
  let reply!: (response: Response) => void;
  const multipart = vi.fn<typeof fetch>(() => new Promise(resolve => { reply = resolve; }));
  vi.stubGlobal("fetch", multipart);
  act(() => toggle("b").click());
  const upload = beginImport(keep);
  const old = repairButton();
  await act(async () => { upload(); upload(); old.click(); });
  expect(multipart).toHaveBeenCalledTimes(1);
  const [path, options] = multipart.mock.calls[0];
  expect(path).toMatch(/\/projects\/book\/blocks\/b\/ref$/);
  const form = options!.body as FormData;
  expect(form.get("keep")).toBe(keep ? "1" : null);
  expect((form.get("file") as File).name).toBe("speech.wav");
  expect(repairButton().disabled).toBe(true);
  expect(repairButton("c").disabled).toBe(false);
  const accepted = recordedBook("confirmed", !keep);
  if (!keep) accepted.chapters[0].blocks[1].takes.pop();
  let install!: (value: typeof accepted) => void;
  vi.mocked(speechApi.get).mockImplementationOnce(() => new Promise(resolve => { install = resolve; }));
  await act(async () => { reply(Response.json(accepted)); });
  expect(repairButton().disabled).toBe(true);
  act(() => { repairButton().click(); toggle("c").click(); });
  act(() => toggle("b").click());
  expect(repairButton().disabled).toBe(true);
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  await act(async () => { install(structuredClone(accepted)); });
  expect(repairButton().disabled).toBe(false);
  if (keep) expect(side().textContent).toContain("recordedEdit.active");
  await act(async () => repairButton().click());
  expect(document.querySelector('[role="dialog"]')).not.toBeNull();
  expect(multipart).toHaveBeenCalledTimes(1);
});

it.each(["conflicting", "failed"])("recovers the %s recording read without repeating the upload", async problem => {
  await editor();
  acceptCloning();
  const post = vi.spyOn(speechApi, "setOwnRef").mockResolvedValue(recordedBook("original"));
  const get = vi.mocked(speechApi.get);
  if (problem === "failed") get.mockRejectedValueOnce(new Error("offline"));
  else get.mockResolvedValueOnce(recordedBook("other"));
  act(() => toggle("b").click());
  const upload = beginImport(true);
  await act(async () => { upload(); });
  expect(post).toHaveBeenCalledOnce();
  expect(repairButton().disabled).toBe(true);
  get.mockResolvedValueOnce(recordedBook("pinned", true));
  const retry = Array.from(side().querySelectorAll("button")).find(x => x.textContent === "recordedEdit.retry")!;
  await act(async () => { retry.click(); });
  expect(post).toHaveBeenCalledOnce();
  expect(repairButton().disabled).toBe(false);
  expect(side().textContent).not.toContain("recordedEdit.active");
});

it("an old upload cannot reload or unlock a new session for the same pid", async () => {
  const { ui, rerender } = await editor();
  acceptCloning();
  const releases: Array<(value: ReturnType<typeof book>) => void> = [];
  vi.spyOn(speechApi, "setOwnRef").mockImplementation(() => new Promise(resolve => releases.push(resolve)));
  const start = async () => {
    act(() => toggle("b").click());
    const upload = beginImport(true);
    await act(async () => { upload(); });
    expect(repairButton().disabled).toBe(true);
  };
  await start();
  await rerender(ui("other"));
  await rerender(ui("book"));
  await start();
  const get = vi.mocked(speechApi.get);
  const reads = get.mock.calls.length;
  await act(async () => releases[0](recordedBook("old")));
  expect(get.mock.calls).toHaveLength(reads);
  expect(repairButton().disabled).toBe(true);
  get.mockResolvedValueOnce(recordedBook("new"));
  await act(async () => releases[1](recordedBook("new")));
  expect(get.mock.calls).toHaveLength(reads + 1);
  expect(repairButton().disabled).toBe(false);
});

function pointer(target: EventTarget, type: string, pointerId = 1) {
  act(() => { target.dispatchEvent(new PointerEvent(type, { pointerId, bubbles: true, cancelable: true })); });
}
function typeText(input: HTMLInputElement | HTMLTextAreaElement, text: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
const filter = (text: string) => typeText(document.querySelector<HTMLInputElement>('[aria-label="speech.filterSearch"]')!, text);

async function editor(initial = book()) {
  const studio = createFakeStudio({ book: initial, other: book() });
  vi.mocked(speechApi.get).mockImplementation(studio.speechApi.get);
  vi.mocked(speechApi.put).mockImplementation(studio.speechApi.put);
  const commits = vi.fn();
  const ui = (pid: string) => <Profiler id="editor" onRender={commits}><ProjectEditor pid={pid} onBack={vi.fn()} /></Profiler>;
  const view = await mount(ui("book"));
  return { ...view, studio, commits, ui };
}

it("long press plays B once", async () => {
  const { studio } = await editor();
  act(() => toggle("a").click());
  expect(side().firstElementChild).not.toBeNull();
  const from = field("a");
  act(() => from.focus());
  typeText(from, "edited");
  filter("next");
  const play = row("b").querySelector<HTMLButtonElement>('[aria-label="speech.play"]')!;
  expect(play.disabled).toBe(false);
  pointer(play, "pointerdown");
  act(() => play.focus());
  expect(toggle("b").getAttribute("aria-expanded")).toBe("true");
  await advance(800);
  expect(from.isConnected).toBe(true);
  expect(studio.calls.filter(call => call.method === "put")).toMatchObject([
    { project: { chapters: [{ blocks: expect.arrayContaining([expect.objectContaining({ id: "a", text: "edited" })]) }] } },
  ]);
  pointer(play, "pointerup");
  await advance(30);
  expect(row("b").previousElementSibling).toBe(row("a"));
  expect(document.activeElement).toBe(play);
  expect(created).toHaveLength(0);
  pointer(play, "click");
  expect(from.isConnected).toBe(true);
  expect(played).toHaveLength(1);
  expect(played[0].src).toBe("take-2.flac?n=2");
  await advance(0);
  expect(from.isConnected).toBe(false);
  expect(play.isConnected).toBe(true);
  const ended = played[0].onended!;
  act(() => ended());
  expect(played[0].onended).toBeNull();
  act(() => ended());
  await advance(1500);
  expect(created).toHaveLength(1);
  expect(played).toEqual(created);
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("4500 rows keep newer input", async () => {
  const watched = new Map<Element, IntersectionObserverCallback>();
  class Observer {
    readonly callback: IntersectionObserverCallback;
    constructor(callback: IntersectionObserverCallback, options: IntersectionObserverInit) {
      expect(options.root).toBe(document.querySelector("[data-block-scroll]"));
      this.callback = callback;
    }
    observe(target: Element) { watched.set(target, this.callback); }
    unobserve(target: Element) { watched.delete(target); }
  }
  vi.stubGlobal("IntersectionObserver", Observer);
  const { container, studio, unmount, commits } = await editor(book(4500));
  function intersect(id: string, isIntersecting: boolean) {
    const target = row(id);
    const report = watched.get(target)!;
    const rootBounds = new DOMRect(0, 0, 800, 600);
    const boundingClientRect = new DOMRect(0, isIntersecting ? 100 : -50, rootBounds.width, 43);
    const entry: IntersectionObserverEntry = {
      target, isIntersecting, rootBounds, boundingClientRect,
      intersectionRect: isIntersecting ? boundingClientRect : new DOMRect(),
      intersectionRatio: isIntersecting ? 1 : 0,
      time: performance.now(),
    };
    act(() => report([entry], {} as IntersectionObserver));
  }
  expect(watched.size).toBe(4500);
  expect(container.querySelectorAll("textarea")).toHaveLength(0);
  intersect("100", true);
  intersect("101", true);
  const text = field("101");
  act(() => text.focus());
  typeText(text, "first");
  const pending = studio.deferNext("put", "book");
  vi.mocked(speechApi.put).mockImplementationOnce(async (...args) => {
    const saved = await studio.speechApi.put(...args);
    saved.status!["101"] = { state: "ready", key: "new" };
    return saved;
  });
  await advance(700);
  await advance(500);
  expect(studio.calls.map(call => call.method)).toEqual(["get", "put"]);
  typeText(text, "newer draft");
  text.setSelectionRange(2, 6);
  const list = container.querySelector<HTMLElement>("[data-block-scroll]")!;
  list.scrollTop = 1000;
  list.dispatchEvent(new Event("scroll"));
  intersect("100", false);
  intersect("101", false);
  intersect("102", true);
  expect(container.querySelectorAll("textarea")).toHaveLength(2);
  const status = list.querySelector("select")!;
  act(() => {
    status.value = "pending";
    status.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await act(async () => pending.resolve());
  expect(row("101").textContent).toContain("speech.state_ready");
  filter("next");
  expect(field("101")).toBe(text);
  expect(document.activeElement).toBe(text);
  expect([text.selectionStart, text.selectionEnd, text.value]).toEqual([2, 6, "newer draft"]);
  act(() => text.blur());
  expect(text.isConnected).toBe(false);
  await advance(1200);
  const writes = studio.calls.filter(call => call.method === "put");
  expect(writes.map(call => call.project.chapters[0].blocks[104].text)).toEqual(["first", "newer draft"]);
  const settled = commits.mock.calls.length;
  await advance(2000);
  expect(commits).toHaveBeenCalledTimes(settled);
  await unmount();
  expect(watched.size).toBe(0);
}, 20000);

it("portal and keyboard", async () => {
  const { commits } = await editor();
  act(() => toggle("a").click());
  const text = field("a");
  act(() => text.focus());
  typeText(text, "changed text");
  text.setSelectionRange(3, 7);
  filter("next");
  const language = side().querySelector<HTMLSelectElement>('[aria-label="speech.blockLang"]')!;
  act(() => language.focus());
  expect(document.activeElement).toBe(language);
  act(() => text.focus());
  expect(document.activeElement).toBe(text);
  expect([text.selectionStart, text.selectionEnd, text.value]).toEqual([3, 7, "changed text"]);
  const count = commits.mock.calls.length;
  act(() => language.focus());
  act(() => text.focus());
  expect(commits).toHaveBeenCalledTimes(count);
  act(() => field("b").focus());
  expect(text.isConnected).toBe(false);
  expect(toggle("b").getAttribute("aria-expanded")).toBe("true");
  const close = side().querySelector<HTMLButtonElement>('[aria-label="a11y.close"]')!;
  act(() => close.focus());
  act(() => close.click());
  expect(side().firstElementChild).toBeNull();
  expect(toggle("b").getAttribute("aria-expanded")).toBe("false");
});

it("refocus cancels release", async () => {
  await editor();
  act(() => toggle("a").click());
  const text = field("a");
  act(() => text.focus());
  filter("next");
  const other = field("b");
  pointer(other, "pointerdown");
  act(() => other.focus());
  pointer(other, "pointerup");
  act(() => text.focus());
  typeText(text, "more");
  text.setSelectionRange(2, 2);
  pointer(window, "click");
  await advance(1500);
  expect(field("a")).toBe(text);
  expect(document.activeElement).toBe(text);
  expect([text.selectionStart, text.value]).toEqual([2, "more"]);
  expect(toggle("a").getAttribute("aria-expanded")).toBe("true");
  act(() => other.focus());
  expect(text.isConnected).toBe(false);
});

it("focusless selection", async () => {
  await editor();
  act(() => toggle("a").click());
  const text = field("a");
  act(() => text.focus());
  typeText(text, "still typing");
  text.setSelectionRange(3, 3);
  filter("next");
  act(() => row("b").click());
  expect(toggle("b").getAttribute("aria-expanded")).toBe("true");
  expect(document.activeElement).toBe(text);
  expect([text.value, text.selectionStart]).toEqual(["still typing", 3]);
  act(() => text.blur());
  expect(text.isConnected).toBe(false);
  filter("next C");
  act(() => field("c").click());
  expect(row("b")).toBeNull();
  expect(toggle("c").getAttribute("aria-expanded")).toBe("true");
  filter("none");
  act(() => side().querySelector<HTMLButtonElement>('[aria-label="a11y.close"]')!.click());
  expect(row("c")).toBeNull();
  expect(side().firstElementChild).toBeNull();
});

it.each(["outside", "pointercancel"])("no play: %s", async end => {
  await editor();
  act(() => toggle("a").click());
  filter("next");
  const play = row("b").querySelector<HTMLButtonElement>('[aria-label="speech.play"]')!;
  pointer(play, "pointerdown");
  act(() => play.focus());
  pointer(window, "pointerup", 2);
  await advance(600);
  expect(row("a")).not.toBeNull();
  if (end === "outside") pointer(window, "pointerup");
  else pointer(play, "pointercancel");
  await advance(0);
  expect(row("a")).toBeNull();
  await advance(1500);
  expect(created).toHaveLength(0);
  expect(played).toHaveLength(0);
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("unmount removes listeners", async () => {
  const added = vi.spyOn(window, "addEventListener");
  const removed = vi.spyOn(window, "removeEventListener");
  const { unmount } = await editor();
  act(() => toggle("a").click());
  pointer(field("b"), "pointerdown");
  act(() => field("b").focus());
  await unmount();
  for (const event of ["pointerdown", "pointerup", "pointercancel", "click", "blur"]) {
    const listeners = added.mock.calls.filter(([name]) => name === event);
    expect(listeners.length).toBeGreaterThan(0);
    expect(removed.mock.calls.filter(([name]) => name === event)).toEqual(expect.arrayContaining(listeners));
  }
  pointer(window, "pointerup");
  await advance(1500);
});

function menuItem(key: string) {
  return Array.from(document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(button => button.textContent === key)!;
}

it.each(["Delete", "menu", "remove"])("undo: %s", async method => {
  await editor();
  act(() => row("a").click());
  act(() => toggle("a").click());
  filter("next");
  expect(row("a")).not.toBeNull();
  if (method === "Delete") {
    act(() => { document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true })); });
  } else if (method === "menu") {
    act(() => { row("a").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true })); });
    act(() => menuItem("speech.deleteChosen").click());
  } else {
    const remove = Array.from(side().querySelectorAll("button")).find(button => button.textContent === "speech.deleteBlock")!;
    act(() => remove.click());
  }
  expect(row("a")).toBeNull();
  expect(side().classList.contains("hidden")).toBe(true);
  await act(async () => document.querySelector<HTMLButtonElement>('[aria-label="speech.undo"]')!.click());
  expect(row("a")).toBeNull();
  filter("");
  expect(toggle("a").getAttribute("aria-expanded")).toBe("false");
  act(() => { row("c").dispatchEvent(new MouseEvent("click", { bubbles: true, shiftKey: true })); });
  const checked = (id: string) => row(id).querySelector<HTMLInputElement>('[aria-label="speech.selectBlock"]')!.checked;
  expect(["a", "b", "c"].map(checked)).toEqual([false, false, true]);
});

it("merge during press", async () => {
  await editor();
  act(() => toggle("b").click());
  filter("draft");
  pointer(field("a"), "pointerdown");
  act(() => field("a").focus());
  const merge = Array.from(side().querySelectorAll("button")).find(button => button.textContent === "speech.mergeNext")!;
  act(() => merge.click());
  expect(row("b")).toBeNull();
  await act(async () => document.querySelector<HTMLButtonElement>('[aria-label="speech.undo"]')!.click());
  expect(row("b")).toBeNull();
  filter("");
  const text = field("b");
  act(() => text.focus());
  filter("draft");
  pointer(window, "pointerup");
  await advance(1500);
  expect(field("b")).toBe(text);
  expect(document.activeElement).toBe(text);
});

it("reload keeps live selection", async () => {
  await editor();
  act(() => row("b").click());
  act(() => row("a").querySelector<HTMLInputElement>('[aria-label="speech.selectBlock"]')!.click());
  act(() => toggle("a").click());
  filter("next");
  const reduced = book();
  reduced.chapters[0].blocks.shift();
  vi.mocked(speechApi.get).mockResolvedValueOnce(reduced);
  const reload = () => act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "book" } }));
  });
  await reload();
  expect(row("a")).toBeNull();
  expect(side().classList.contains("hidden")).toBe(true);
  await reload();
  expect(row("a")).toBeNull();
  filter("");
  expect(row("a").querySelector<HTMLInputElement>('[aria-label="speech.selectBlock"]')!.checked).toBe(false);
  expect(row("b").querySelector<HTMLInputElement>('[aria-label="speech.selectBlock"]')!.checked).toBe(true);
});

it("new pid", async () => {
  const { rerender, ui, studio } = await editor();
  act(() => toggle("a").click());
  filter("next");
  pointer(field("b"), "pointerdown");
  act(() => field("b").focus());
  const previousEditor = field("b").closest("main")!;
  await rerender(ui("other"));
  expect(studio.calls.map(call => call.pid)).toEqual(["book", "other"]);
  expect(previousEditor.isConnected).toBe(false);
  expect(document.querySelectorAll("main[data-mcp-page]")).toHaveLength(1);
  expect(row("a")).toBeNull();
  expect(side().firstElementChild).toBeNull();
  filter("");
  const text = field("a");
  act(() => text.focus());
  filter("next");
  pointer(window, "pointercancel");
  await advance(1500);
  expect(field("a")).toBe(text);
  expect(document.activeElement).toBe(text);
});

it.each(["row", "menu"])("insert: %s", async source => {
  const { studio } = await editor();
  filter("next");
  if (source === "row") {
    act(() => row("b").querySelector<HTMLButtonElement>('[aria-label="speech.insertAfter"]')!.click());
  } else {
    act(() => { row("b").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true })); });
    act(() => menuItem("speech.insertAfter").click());
  }
  const inserted = row("b").nextElementSibling!.querySelector("textarea")!;
  expect(inserted.value).toBe("");
  await advance(50);
  expect(document.activeElement).toBe(inserted);
  typeText(inserted, "fresh");
  await advance(700);
  expect(inserted.isConnected).toBe(true);
  act(() => inserted.blur());
  expect(inserted.isConnected).toBe(false);
  await advance(500);
  const writes = studio.calls.filter(call => call.method === "put");
  expect(writes.at(-1)?.project.chapters[0].blocks[2].text).toBe("fresh");
});
