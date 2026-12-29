// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor, { type EditorModel } from "../src/components/speech/ProjectEditor";
import Transport from "../src/components/speech/Transport";
import { api } from "../src/lib/api";
import { speechApi, type Block, type Take } from "../src/lib/speech";
import { wordTarget } from "../src/lib/wordBlockNavigation";
import { mount } from "./support/mounted";

let model: EditorModel;
vi.hoisted(() => {
  vi.stubGlobal("fetch", vi.fn(async () => { throw new Error("unexpected request"); }));
});
const flushStrict = vi.fn();
vi.mock("../src/components/speech/EditorView", () => ({
  renderEditor: (value: EditorModel) => { model = value; return createElement(Transport, {
    blocks: value.transportBlocks, audio: value.audio, playing: value.playing, paused: value.paused,
    waiting: !!value.queue.length, waitAt: value.waitAt, rate: value.speed, start: null,
    continuous: value.continuous, audition: value.auditioning, timeline: value.timeline.entries,
    duration: value.timeline.total, tint: () => "", onContinuous: value.toggleContinuous,
    onSeekProject: value.seekToProject, onPlay: value.listenFrom, onPause: value.pauseAudio,
    onResume: value.resumeAudio, onStop: value.stopAudio, onSkip: value.skip, onRate: value.changeRate,
    onShow: value.showBlock, onEdit: value.editSpoken,
  }); },
}));
vi.mock("../src/lib/useSpeechProject", () => ({
  useSpeechProject: () => ({
    project, flushStrict, diagnosticActivity: { isBusy: () => false }, isDiagnosticCurrent: () => true,
  }),
}));
vi.mock("../src/lib/cloudConsent", () => ({
  CLOUD_ENGINE_NAMES: { fal: "fal" }, askCloud: vi.fn(), askDirector: vi.fn(),
}));
vi.mock("../src/lib/voices", () => ({ useVoices: () => ({}), errorText: String }));
vi.mock("../src/lib/mcpBridge", () => ({
  useChanged: vi.fn(), JOBS_CHANGED: "jobs", PROJECT_CHANGED: "project",
}));
vi.mock("../src/lib/editorBridge", () => ({ usePublishEditor: vi.fn() }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [] }));
vi.mock("../src/lib/performance/session", () => ({ useActingSession: () => null }));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));


const text = "<joy>Café [pause 200ms] м+ир мир";
const take = {
  n: 1, file: "one.wav", key: "k", duration: 6, text, cut: [2, 5],
  qc: { text_checked: true, timed: [["cafe\u0301", 2, 2.5], ["мир", 3.25, 4], ["мир", 4, 5]] },
} as Take;
const other = {
  ...take, n: 2, file: "two.wav", cut: [0, 2],
  qc: { text_checked: true, timed: [["café", 0, 0.5], ["мир", 1, 1.5], ["мир", 1.5, 2]] },
} as Take;
const row = (id: string, recording = take) => ({
  id, text, speaker: "s", takes: [recording], active: 1, pinned: null, hidden: false,
} as Block);
const first = row("a", { ...take, cut: null, duration: 5 });
const second = { ...row("b"), takes: [take, other] };
let project = {
  name: "book", cast: {}, settings: { engine: "supertonic", pause_same_ms: 300, pause_switch_ms: 600 },
  chapters: [
    { id: "first", blocks: [first, { ...row("hidden"), hidden: true }, row("stale")] },
    { id: "second", blocks: [second, row("c", { ...take, qc: { ...take.qc!, passed: false } })] },
  ],
  status: Object.fromEntries(["a", "hidden", "stale", "b", "c"].map(id =>
    [id, { state: id === "stale" ? "stale" : id === "c" ? "failed" : "ready", key: "k" }])),
};
const play = vi.fn(async () => {});
class Player extends EventTarget {
  duration = 6;
  currentTime = 0;
  readyState = 4;
  paused = true;
  play() { this.paused = false; return play(); }
  pause() { this.paused = true; }
}
const editor = () => createElement(ProjectEditor, { pid: "A", onBack: vi.fn() });
function press(key: string, target: EventTarget = document.body, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  act(() => { target.dispatchEvent(event); });
  return event.defaultPrevented;
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  localStorage.setItem("speech.continuous", "1");
  vi.stubGlobal("Audio", Player);
  vi.stubGlobal("HTMLMediaElement", { HAVE_METADATA: 1 });
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(speechApi, "queue").mockResolvedValue({ queue: [] });
  vi.spyOn(speechApi, "synth").mockRejectedValue(new Error("unexpected synthesis"));
});
afterEach(() => {
  expect(speechApi.synth).not.toHaveBeenCalled();
  expect(flushStrict).not.toHaveBeenCalled();
  expect([second.active, second.pinned]).toEqual([1, null]);
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

it("steps around gaps and rejects missing, mismatched, overlapping and out-of-cut evidence", () => {
  expect(wordTarget(text, take, 3, -1)).toBe(2);
  expect(wordTarget(text, take, 3, 1)).toBe(3.25);
  expect(wordTarget(text, take, 2, -1)).toBeNull();
  expect(wordTarget(text, take, 4, 1)).toBeNull();
  expect(wordTarget(text, { ...take, qc: null }, 2, 1)).toBeNull();
  expect(wordTarget(text, { ...take, qc: { ...take.qc!, text_checked: false } }, 2, 1)).toBeNull();
  for (const [start, end] of [[1, 2], [2, 2.5], [4, 3], [3, 4.1], [3, Infinity], [NaN, 4]]) {
    const timed = take.qc!.timed!.slice();
    timed[1] = ["мир", start, end];
    expect(wordTarget(text, { ...take, qc: { ...take.qc!, timed } }, 2, 1)).toBeNull();
  }
});

it("moves the real paused transport without playing or losing the absolute cut", async () => {
  const { container } = await mount(editor());
  expect(press("ArrowDown")).toBe(false);
  act(() => model.listenFrom("b"));
  press(" ");
  expect(press("ArrowRight")).toBe(true);
  expect(model.audio.current!.currentTime).toBe(3.25);
  act(() => { vi.advanceTimersByTime(110); });
  expect(container.querySelector<HTMLInputElement>("input[type=range]")!.valueAsNumber).toBe(8.25);
  press("ArrowRight");
  expect(model.audio.current!.currentTime).toBe(4);
  press("ArrowLeft");
  expect(model.audio.current!.currentTime).toBe(3.25);
  press("ArrowUp");
  expect(model.playing).toBe("a");
  press("ArrowDown");
  expect(model.playing).toBe("b");
  press("ArrowDown");
  expect(model.playing).toBe("c");
  expect(press("ArrowDown")).toBe(false);
  expect(play).toHaveBeenCalledTimes(1);
  press(" ");
  expect(play).toHaveBeenCalledTimes(2);
});

it.each(["ArrowUp", "ArrowDown"])("leaves a held chapter gap with %s", async key => {
  await mount(editor());
  act(() => model.listenFrom("a"));
  act(() => { model.audio.current!.onended!(new Event("ended")); });
  press(" ");
  expect(model.waitAt).toBe(5);
  press(key);
  expect(model.playing).toBe(key === "ArrowUp" ? "a" : "b");
  expect(model.paused).toBe(true);
  act(() => { vi.advanceTimersByTime(2500); });
  expect(play).toHaveBeenCalledTimes(1);
});

it("uses the audition's own marks and refuses a changed selection", async () => {
  const { rerender } = await mount(editor());
  act(() => model.actions(second).ab(2));
  press("ArrowRight");
  expect(model.audio.current!.currentTime).toBe(1);
  const original = project;
  project = { ...project, chapters: project.chapters.map(ch => ({ ...ch,
    blocks: ch.blocks.map(b => b === second ? { ...b, active: 2 } : b),
  })) };
  await rerender(editor());
  project = original;
  expect(press("ArrowRight")).toBe(false);
  expect(play).toHaveBeenCalledTimes(1);
});

it("keeps rapid intentions before metadata and retires them on stop", async () => {
  vi.stubGlobal("Audio", class extends Player { readyState = 0; });
  await mount(editor());
  act(() => model.listenFrom("b"));
  const element = model.audio.current!;
  press("ArrowRight");
  press("ArrowRight");
  element.dispatchEvent(new Event("loadedmetadata"));
  expect(element.currentTime).toBe(4);
  act(() => model.seekToProject(0));
  act(() => model.stopAudio());
  act(() => { vi.advanceTimersByTime(500); });
  expect(model.audio.current).toBeNull();
  expect(play).toHaveBeenCalledTimes(1);
});

it("leaves fields, controls and modified arrows alone and adds no single-mode tail", async () => {
  await mount(editor());
  act(() => model.toggleContinuous());
  act(() => model.listenFrom("a"));
  for (const tag of ["button", "input", "select", "textarea", "a", "div"]) {
    const field = document.body.appendChild(document.createElement(tag));
    if (tag === "div") field.setAttribute("role", "slider");
    expect(press("ArrowDown", field)).toBe(false);
    field.remove();
  }
  expect(press("ArrowDown", document.body, { shiftKey: true })).toBe(false);
  press("ArrowDown");
  expect(model.playing).toBe("b");
  expect(model.queue).toEqual([]);
});
