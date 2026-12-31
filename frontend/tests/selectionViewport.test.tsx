import { act } from "react";
import { afterAll, beforeEach, expect, it, onTestFinished, vi } from "vitest";
import tauriConfig from "../../desktop/src-tauri/tauri.conf.json";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import { api, JobCancelledError, journalApi } from "../src/lib/api";
import { openEditor } from "../src/lib/editorBridge";
import { coveringLayerOpen, LAYER_OPENED } from "../src/lib/escape";
import i18n from "../src/lib/i18n";
import { speechApi } from "../src/lib/speech";
import { applyUiScale, UI_SCALE_EVENT } from "../src/lib/uiScale";
import type {} from "../src/locales/additions/viewportselection";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";

vi.hoisted(() => {
  vi.stubGlobal("fetch", async (url: string) => {
    if (url === "/settings/ui-lang") return new Response();
    throw new Error(`Unexpected request: ${url}`);
  });
});
vi.mock("../src/lib/speech", async (importOriginal) => {
  const speech = await importOriginal<typeof import("../src/lib/speech")>();
  return { ...speech, speechApi: { ...speech.speechApi, get: vi.fn(), put: vi.fn() } };
});

const originalLanguage = i18n.language;
const originalZoom = document.documentElement.style.zoom;
const observed = new Map<Element, () => void>();
let available: number;
let intrinsic: number;
const toolbar = () => document.querySelector<HTMLElement>(`[role="toolbar"][aria-label="${i18n.t("speech.selection")}"]`);
const trigger = () => toolbar()!.querySelector<HTMLButtonElement>("button[aria-expanded]");
const button = (text: string) => [...toolbar()!.querySelectorAll("button")].find((b) => b.textContent === text)!;
const field = (id: string) => document.getElementById(`block-${id}`)!.querySelector("textarea")!;
const selected = () => openEditor()!.state().selected as string[];

beforeEach(async () => {
  vi.stubGlobal("__APP_VERSION__", tauriConfig.version);
  available = 375;
  intrinsic = 1100;
  applyUiScale(150);
  await i18n.changeLanguage("ru");
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame"] });
  vi.stubGlobal("ResizeObserver", class {
    private readonly nodes = new Set<Element>();
    private readonly measure: () => void;
    constructor(measure: () => void) { this.measure = measure; }
    observe(node: Element) { this.nodes.add(node); observed.set(node, this.measure); }
    unobserve(node: Element) { this.nodes.delete(node); observed.delete(node); }
    disconnect() { for (const node of this.nodes) this.unobserve(node); }
  });
  const bounds = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    const bar = toolbar();
    if (this === bar) return new DOMRect(0, 280, available, 60);
    if (this === bar?.firstElementChild) return new DOMRect(0, 280, intrinsic * Number(document.documentElement.style.zoom), 60);
    return bounds.call(this);
  });
  vi.mocked(speechApi.get).mockResolvedValue(project([
    block("a", "one"), block("b", "two"), block("c", "three", [], { engine: "other" }),
  ]));
  vi.mocked(speechApi.put).mockReset().mockImplementation(async (_, book) => structuredClone(book));
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(api, "voices").mockResolvedValue({ voices: [], broken: [] });
  vi.spyOn(speechApi, "engines").mockResolvedValue({ engines: [{
    id: "higgs", name: "Higgs", languages: ["ru"], params: [], seed_modes: [], tag_format: "[{value}]",
    tags: [["emotion", ["anger"]]], sentence_tags: ["emotion"], glued_tags: [], presets: [],
    direction: true, direction_presets_only: false, clone: "", continuation: false, streaming: false,
    deterministic_seed: false, max_chars: 500, reads: { stress: true, yo: false, phonemes: false, accent: false },
    needs_voice: false, ref_text_required: false, ref_max_secs: null, unavailable: null,
  }] });
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "job" });
  vi.spyOn(speechApi, "stress").mockImplementation(async (text) => ({ text, words: [], russian: false }));
  onTestFinished(async () => {
    vi.clearAllTimers();
    vi.useRealTimers();
    vi.restoreAllMocks();
    document.documentElement.style.zoom = originalZoom;
    await i18n.changeLanguage(originalLanguage);
    expect(observed.size).toBe(0);
  });
});

afterAll(() => vi.unstubAllGlobals());

function resize(width: number) {
  available = width;
  act(() => observed.get(toolbar()!)!());
}

function scale(percent: number) {
  act(() => {
    applyUiScale(percent);
    window.dispatchEvent(new CustomEvent(UI_SCALE_EVENT, { detail: percent }));
  });
}

function select(id: string, shiftKey = false) {
  act(() => {
    document.getElementById(`block-${id}`)!.dispatchEvent(new MouseEvent("click", { bubbles: true, shiftKey }));
  });
}

function touch(element: HTMLElement) {
  act(() => {
    for (const type of ["pointerdown", "pointerup", "click"]) {
      element.dispatchEvent(new PointerEvent(type, { pointerType: "touch", bubbles: true, cancelable: true }));
    }
  });
}

function key(key: string, shiftKey = false) {
  act(() => {
    const active = document.activeElement as HTMLElement;
    const event = new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true });
    if (!active.dispatchEvent(event)) return;
    // happy-dom does not dispatch a button's native click or move focus on Tab.
    if (key === "Tab") {
      const stops = [...toolbar()!.querySelectorAll<HTMLElement>("button:not([disabled]), select:not([disabled])")];
      stops[stops.indexOf(active) + (shiftKey ? -1 : 1)].focus();
    } else if ((key === "Enter" || key === " ") && active instanceof HTMLButtonElement) active.click();
  });
}

it("keeps the inserted draft and Shift anchor through resize and zoom", async () => {
  const { container } = await mount(<ProjectEditor pid="p" onBack={vi.fn()} />);
  expect(toolbar()).toBeNull();
  const add = container.querySelector<HTMLButtonElement>(`#block-a [aria-label="${i18n.t("speech.insertAfter")}"]`)!;
  act(() => add.click());
  act(() => { vi.advanceTimersByTime(32); });
  expect(selected()).toHaveLength(1);
  const [id] = selected();
  const input = field(id);
  expect(document.activeElement).toBe(input);
  expect(toolbar()!.textContent).toContain(i18n.t("speech.selectedCount", { n: 1 }));
  expect(trigger()!.getAttribute("aria-expanded")).toBe("false");
  expect(toolbar()!.querySelectorAll("button")).toHaveLength(2);
  expect(toolbar()!.querySelector("select")).toBeNull();
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, "draft");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  resize(1440);
  scale(90);
  expect(trigger()).toBeNull();
  expect(button(i18n.t("speech.voiceSelected")).disabled).toBe(false);
  scale(150);
  expect(button(i18n.t("speech.voiceSelected"))).toBeUndefined();
  scale(100);
  expect(trigger()).toBeNull();
  resize(850);
  expect(trigger()).not.toBeNull();
  expect(document.activeElement).toBe(input);
  expect(input.value).toBe("draft");
  expect(selected()).toEqual([id]);
  select("c", true);
  expect(selected()).toEqual([id, "b", "c"]);
  act(() => input.blur());
  expect(openEditor()!.state().blocks).toContainEqual(expect.objectContaining({ id, text: "draft" }));
});

it("discloses actions by keyboard or touch without covering playback", async () => {
  const { rerender } = await mount(<ProjectEditor pid="p" onBack={vi.fn()} />);
  select("a");
  const opened = vi.fn();
  window.addEventListener(LAYER_OPENED, opened);
  onTestFinished(() => window.removeEventListener(LAYER_OPENED, opened));
  const source = trigger()!;
  expect(source.textContent).toBe(i18n.t("selectionToolbar.actions"));
  act(() => source.focus());
  key("Enter");
  expect(source.getAttribute("aria-expanded")).toBe("true");
  const panel = document.getElementById(source.getAttribute("aria-controls")!)!;
  expect(panel.querySelectorAll("button")).toHaveLength(7);
  expect(panel.contains(button(i18n.t("speech.spellNumerals")))).toBe(true);
  key("Tab");
  expect(document.activeElement).toBe(panel.querySelector("select"));
  key("Tab");
  expect(document.activeElement).toBe(button(i18n.t("review.approveSelected")));
  key("Tab", true);
  expect(document.activeElement).toBe(panel.querySelector("select"));
  expect(coveringLayerOpen()).toBe(false);
  key("Escape");
  expect(panel.isConnected).toBe(false);
  expect(document.activeElement).toBe(source);
  key(" ");
  expect(source.getAttribute("aria-expanded")).toBe("true");
  act(() => field("b").focus());
  expect(document.activeElement).toBe(field("b"));
  expect(source.getAttribute("aria-expanded")).toBe("false");
  touch(source);
  expect(source.getAttribute("aria-expanded")).toBe("true");
  touch(document.body);
  expect(source.getAttribute("aria-expanded")).toBe("false");
  expect(selected()).toEqual(["a"]);
  expect(opened).not.toHaveBeenCalled();
  expect(speechApi.put).not.toHaveBeenCalled();
  expect(speechApi.synth).not.toHaveBeenCalled();
  expect(speechApi.stress).not.toHaveBeenCalled();
  touch(source);
  await rerender(<ProjectEditor pid="next" onBack={vi.fn()} />);
  expect(source.isConnected).toBe(false);
  expect(toolbar()?.querySelector('[aria-expanded="true"]')).toBeFalsy();
});

it("voices only current IDs once and disables voicing during a job", async () => {
  let cancel!: () => void;
  vi.spyOn(api, "watchJob").mockImplementation(() => new Promise((_, reject) => {
    cancel = () => reject(new JobCancelledError());
  }));
  await mount(<ProjectEditor pid="p" onBack={vi.fn()} />);
  select("a");
  touch(trigger()!);
  const voice = button(i18n.t("speech.voiceSelected"));
  expect(selected()).toEqual(["a"]);
  select("b");
  select("c", true);
  select("c", true);
  expect(selected()).toEqual(["b", "c"]);
  expect(voice.disabled).toBe(false);
  await act(async () => voice.click());
  expect(speechApi.synth).toHaveBeenCalledExactlyOnceWith("p", { ids: ["b", "c"], force: true });
  expect(voice.disabled).toBe(true);
  await act(async () => voice.click());
  expect(speechApi.synth).toHaveBeenCalledTimes(1);
  await act(async () => cancel());
  expect(voice.disabled).toBe(false);
});

it("applies emotion, approval, stress and visibility to the group", async () => {
  vi.spyOn(journalApi, "write").mockImplementation(async (tone, text) => ({
    id: 1, at: Date.now(), source: "studio", tone, text, verb: "", kind: "", target: "",
  }));
  vi.mocked(speechApi.get).mockResolvedValueOnce(project([
    block("a", "one", [take(1)]),
    block("b", "two", [take(2, { text: "two" })]),
    block("c", "three", [], { engine: "other" }),
  ]));
  await mount(<ProjectEditor pid="p" onBack={vi.fn()} />);
  select("c");
  touch(trigger()!);
  expect(toolbar()!.querySelector("select")).toBeNull();
  select("a");
  select("b", true);
  const emotion = toolbar()!.querySelector("select")!;
  for (const value of ["anger", "-"]) {
    act(() => {
      emotion.value = value;
      emotion.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(field("a").value).toBe(value === "-" ? "one" : "[anger]one");
    expect(field("b").value).toBe(value === "-" ? "two" : "[anger]two");
    expect(field("c").value).toBe("three");
  }
  await act(async () => button(i18n.t("speech.stressBlock")).click());
  expect(vi.mocked(speechApi.stress).mock.calls).toEqual([["one", "ru"], ["two", "ru"]]);
  touch(button(i18n.t("review.approveSelected")));
  for (const hidden of [true, false]) {
    touch(button(i18n.t("speech.hideShow")));
    expect(openEditor()!.state().blocks).toMatchObject([{ hidden }, { hidden }, { hidden: false }]);
  }
  await act(async () => { await vi.advanceTimersByTimeAsync(550); });
  const saved = vi.mocked(speechApi.put).mock.lastCall![1];
  expect(saved.chapters[0].blocks.map((b) => b.review)).toEqual(["approved", "approved", undefined]);
  expect(saved.chapters[0].blocks.map((b) => b.approved_take)).toEqual([1, 2, undefined]);
});

it("remeasures translations, clears selection and restores a blank last row", async () => {
  available = 1800;
  await mount(<ProjectEditor pid="p" onBack={vi.fn()} />);
  select("b");
  expect(trigger()).toBeNull();
  touch(button(i18n.t("speech.selectAll")));
  expect(selected()).toEqual(["a", "b", "c"]);
  intrinsic = 1300;
  await act(async () => { await i18n.changeLanguage("es"); });
  expect(trigger()!.textContent).toBe("Acciones");
  touch(trigger()!);
  touch(toolbar()!.querySelector<HTMLButtonElement>(`[aria-label="${i18n.t("speech.selectNone")}"]`)!);
  expect(selected()).toEqual([]);
  expect(toolbar()).toBeNull();
  select("b");
  touch(trigger()!);
  touch(button(i18n.t("speech.selectAll")));
  touch(button(i18n.t("speech.deleteSelected")));
  expect(selected()).toEqual([]);
  expect(toolbar()).toBeNull();
  expect(openEditor()!.state().blocks).toMatchObject([{ text: "", speaker: i18n.t("speech.narrator") }]);
});
