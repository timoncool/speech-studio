// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor, { type EditorModel } from "../src/components/speech/ProjectEditor";
import { api, ApiError, JobCancelledError } from "../src/lib/api";
import { speechApi, type Block } from "../src/lib/speech";
import { LivePlayer, setLivePlaybackEnabled } from "../src/lib/livePlayback";
import { followJob } from "../src/lib/followJob";

let model: EditorModel;
vi.hoisted(() => {
  vi.stubGlobal("fetch", vi.fn(async () => { throw new Error("unexpected request"); }));
});
const flushStrict = vi.fn(async () => {});
const consent = vi.fn(async () => true);
let block: Block;
const project = {
  id: "A", name: "book", chapters: [{ id: "chapter", blocks: [] as Block[] }],
  settings: { engine: "supertonic", autoplay: false }, status: {}, cast: {}, characters: [],
};
vi.mock("../src/components/speech/EditorView", () => ({
  renderEditor: (value: EditorModel) => { model = value; return null; },
}));
vi.mock("../src/lib/useSpeechProject", () => ({
  useSpeechProject: () => ({
    project, flushStrict, diagnosticActivity: { isBusy: () => false }, isDiagnosticCurrent: () => true,
  }),
}));
vi.mock("../src/lib/cloudConsent", () => ({
  CLOUD_ENGINE_NAMES: { fal: "fal" }, askCloud: () => consent(), askDirector: vi.fn(),
}));
vi.mock("../src/lib/voices", () => ({ useVoices: () => ({}), errorText: String }));
vi.mock("../src/lib/mcpBridge", () => ({
  useChanged: vi.fn(), JOBS_CHANGED: "jobs", PROJECT_CHANGED: "project",
}));
vi.mock("../src/lib/editorBridge", () => ({ usePublishEditor: vi.fn() }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [] }));
vi.mock("../src/lib/performance/session", () => ({ useActingSession: () => null }));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));

function deferred() {
  let resolve!: () => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<void>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

let root: Root;
let terminal: ReturnType<typeof deferred>;
const render = (pid: string) => act(async () => {
  root.render(createElement(ProjectEditor, { pid, onBack: vi.fn() }));
});
const restart = () => model.actions(block).restart!();
const event = { project: "A", block: "original" };
const chunk = { ...event, kind: "chunk" as const, sr: 4, data: "AAAAAA==" };
let send: (value: object) => void;
const start = vi.fn();
const stop = vi.fn();
const suspend = vi.fn(async () => {});
const resume = vi.fn(async () => {});
class Context {
  state = "running";
  currentTime = 1;
  suspend() { this.state = "suspended"; return suspend(); }
  resume() { this.state = "running"; return resume(); }
  createAnalyser() { return { connect: (next: unknown) => next }; }
  createGain() { return { gain: {}, connect() {} }; }
  createBuffer() { return { duration: 1, copyToChannel() {} }; }
  createBufferSource() { return { connect() {}, start, stop }; }
  close() {}
}

beforeEach(async () => {
  vi.clearAllMocks();
  vi.stubGlobal("fetch", vi.fn(async () => { throw new Error("unexpected request"); }));
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("AudioContext", Context);
  vi.stubGlobal("EventSource", class {
    set onmessage(fn: (m: { data: string }) => void) {
      send = value => fn({ data: JSON.stringify(value) });
    }
    close() {}
  });
  setLivePlaybackEnabled(true);
  block = { id: "original", speaker: "speaker", text: "one", takes: [] } as unknown as Block;
  project.chapters[0].blocks = [block];
  project.settings.engine = "supertonic";
  project.settings.autoplay = false;
  terminal = deferred();
  vi.mocked(followJob).mockImplementation(id => id === "old" ? terminal.promise : new Promise(() => {}));
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(api, "cancelJob").mockResolvedValue({ status: "cancelling" } as Awaited<ReturnType<typeof api.cancelJob>>);
  vi.spyOn(speechApi, "queue").mockResolvedValue({ queue: [] });
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "old" }).mockResolvedValue({ job_id: "new" });
  root = createRoot(document.createElement("div"));
  await render("A");
  await act(async () => { model.actions(block).synth(false); });
  expect(model.job?.id).toBe("old");
});
afterEach(async () => {
  await act(async () => root.unmount());
  setLivePlaybackEnabled(false);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("stops, cancels once, follows the old terminal and flushes the original after duplication", async () => {
  const save = deferred();
  flushStrict.mockImplementationOnce(() => save.promise);
  send({ ...event, kind: "start" });
  send(chunk);
  await act(async () => { restart(); restart(); });
  expect(stop).toHaveBeenCalledBefore(vi.mocked(api.cancelJob));
  expect(api.cancelJob).toHaveBeenCalledExactlyOnceWith("old");
  expect(flushStrict).toHaveBeenCalledTimes(1);
  block.text = "two";
  project.chapters[0].blocks.unshift({ ...block, id: "copy" });
  await act(async () => terminal.reject(new JobCancelledError()));
  expect(flushStrict).toHaveBeenCalledTimes(2);
  expect(speechApi.synth).toHaveBeenCalledTimes(1);
  await act(async () => save.resolve());
  expect(speechApi.synth).toHaveBeenCalledTimes(2);
  expect(speechApi.synth).toHaveBeenLastCalledWith("A", { ids: ["original"], force: true });
  expect(model.job?.id).toBe("new");
  send({ ...event, kind: "restart" });
  send(chunk);
  expect(start).toHaveBeenCalledTimes(1);
});

it("waits through job_finished and respects a queued answer", async () => {
  vi.mocked(api.cancelJob).mockRejectedValueOnce(new ApiError("job_finished", ""));
  vi.mocked(speechApi.synth).mockResolvedValueOnce({ job_id: "queued", queued: 2 });
  await act(async () => restart());
  expect(speechApi.synth).toHaveBeenCalledTimes(1);
  await act(async () => terminal.resolve());
  expect(speechApi.synth).toHaveBeenCalledTimes(2);
  expect(model.job).toBeNull();
});

it.each(["stop", "ABA", "hidden", "removed", "conflict", "denied", "channel", "cloud", "changed", "unmount"])(
  "does not dispatch on %s", async reason => {
    if (reason === "denied") vi.mocked(api.cancelJob).mockRejectedValueOnce(new Error("denied"));
    await act(async () => restart());
    if (reason === "stop") await act(async () => model.stopSynth());
    if (reason === "ABA") { await render("B"); await render("A"); }
    if (reason === "unmount") await act(async () => root.render(null));
    if (reason === "hidden") block.hidden = true;
    if (reason === "removed") project.chapters[0].blocks = [];
    if (reason === "conflict") flushStrict.mockRejectedValueOnce(new Error("conflict"));
    if (reason === "cloud") { project.settings.engine = "fal"; consent.mockResolvedValueOnce(false); }
    if (reason === "changed") flushStrict.mockImplementationOnce(async () => {
      project.chapters[0].blocks = [{ ...block, text: "changed" }];
    });
    await act(async () => {
      if (reason === "channel") terminal.reject(new Error("lost"));
      else terminal.resolve();
    });
    if (reason === "cloud") expect(consent).toHaveBeenCalledOnce();
    expect(speechApi.synth).toHaveBeenCalledTimes(1);
  });

it("keeps plain stop separate and never restarts a different row", async () => {
  expect(model.actions({ ...block, id: "other" }).restart).toBeUndefined();
  await act(async () => model.actions(block).cancel());
  await act(async () => terminal.reject(new JobCancelledError()));
  expect(api.cancelJob).toHaveBeenCalledExactlyOnceWith("old");
  expect(speechApi.synth).toHaveBeenCalledOnce();
});

it("requires a separate confirmation to stop a group", async () => {
  await act(async () => terminal.resolve());
  await act(async () => { void model.runSynth({ ids: ["original", "other"] }); });
  expect(model.actions(block).restart).toBeUndefined();
  await act(async () => model.actions(block).cancel());
  expect(api.cancelJob).not.toHaveBeenCalled();
  await act(async () => model.groupStop!.confirm());
  expect(api.cancelJob).toHaveBeenCalledExactlyOnceWith("new");
});

it("does not replace an adopted job or let a retired finally remove it", async () => {
  vi.mocked(api.jobs).mockResolvedValue({
    jobs: [{ id: "foreign", kind: "synth", pid: "B", status: "running" }],
  } as Awaited<ReturnType<typeof api.jobs>>);
  await render("B");
  await act(async () => terminal.resolve());
  expect(model.job?.id).toBe("foreign");
  expect(model.actions(block).restart).toBeUndefined();
  expect(api.cancelJob).not.toHaveBeenCalled();
});

it("retires a pending autoplay peek before a fresh take", async () => {
  project.settings.autoplay = true;
  const peek = deferred();
  vi.spyOn(speechApi, "peek").mockImplementation(async () => {
    await peek.promise;
    throw new Error("late");
  });
  await act(async () => terminal.resolve());
  expect(speechApi.peek).toHaveBeenCalledOnce();
  await act(async () => restart());
  await act(async () => peek.resolve());
  expect(api.cancelJob).not.toHaveBeenCalled();
  expect(model.job?.id).toBe("new");
  expect(model.jobError).toBeNull();
});

it("suspends only the project, queues chunks and preserves native Space", async () => {
  send({ ...event, kind: "start" });
  send(chunk);
  const space = (target: EventTarget) => target.dispatchEvent(new KeyboardEvent("keydown", { key: " ", bubbles: true, cancelable: true }));
  for (const tag of ["input", "button", "textarea", "select", "div"]) {
    const element = document.body.appendChild(document.createElement(tag));
    if (tag === "div") element.setAttribute("role", "menu");
    expect(space(element)).toBe(true);
    element.remove();
  }
  expect(space(window)).toBe(false);
  expect(suspend).toHaveBeenCalledOnce();
  send(chunk);
  expect(resume).not.toHaveBeenCalled();
  expect(space(window)).toBe(false);
  expect(resume).toHaveBeenCalledOnce();
  expect(start.mock.calls).toEqual([[1.05], [2.05]]);
  await act(async () => model.stopAudio());
  send(chunk);
  send({ kind: "lagged", missed: 1 });
  send({ ...event, kind: "restart" });
  send(chunk);
  expect(start).toHaveBeenCalledTimes(2);
  const aloud = new LivePlayer(null);
  aloud.handle({ ...chunk, aloud: true });
  expect(aloud.speaking).toBe(true);
  aloud.close();
});
