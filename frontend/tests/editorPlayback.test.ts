import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import i18n from "../src/lib/i18n";
import { CONTINUOUS_KEY } from "../src/lib/continuousPlayback";
import { api, journalApi, type JobEvent, type JobSnapshot } from "../src/lib/api";
import { StatusBar } from "../src/components/shell/TopBar";
import { useStore } from "../src/store";
import { followJob } from "../src/lib/followJob";
import { JOBS_CHANGED } from "../src/lib/mcpBridge";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import { block, chapter, speechProject, speechSettings, take } from "./support/factories";

const ready = (id: string) => block(id, { active: 1, takes: [take(1, { key: id, file: id + ".flac" })] });
const baseProject = speechProject({
  settings: speechSettings({ engine: "drama3" }),
  chapters: [chapter("ch", [block("intro"), ready("a"), block("gap"), ready("old"), ready("b"), block("end")])],
  status: {
    intro: { state: "pending", key: "" }, a: { state: "ready", key: "a" }, gap: { state: "pending", key: "" },
    old: { state: "stale", key: "old" }, b: { state: "ready", key: "b" }, end: { state: "pending", key: "" },
  },
});

let project = baseProject;

vi.mock("../src/lib/appVersion", () => ({ appVersion: "test" }));
const edit = vi.fn<(change: (p: SpeechProject) => SpeechProject) => void>();
vi.mock("../src/lib/useSpeechProject", () => ({ useSpeechProject: () => ({ project, edit }) }));
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: () => undefined }));
vi.mock("../src/lib/engines", async (original) => ({ ...await original<typeof import("../src/lib/engines")>(), useEngines: () => [{ id: "drama3", name: "Drama 3", tags: [["event", ["laughs"]]], params: [], presets: [], direction: true, tag_format: "[{value}]", sentence_tags: [], glued_tags: [] }] }));
vi.mock("../src/lib/voices", async (original) => ({ ...await original<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }) }));

const heard: HTMLAudioElement[] = [];
let root: Root;
let host: HTMLElement;
const button = (key: string, within = "") => {
  const el = host.querySelector<HTMLButtonElement>(within + ' button[aria-label="' + i18n.t(key) + '"]');
  if (!el) throw new Error("Missing button " + key);
  return el;
};
const click = async (key: string, within?: string) => act(async () => { button(key, within).click(); });
const advance = async (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const finish = async () => act(async () => { heard.at(-1)!.dispatchEvent(new Event("ended")); });

beforeEach(async () => {
  project = baseProject;
  vi.useFakeTimers();
  edit.mockClear();
  localStorage.removeItem(CONTINUOUS_KEY);
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(speechApi, "synth");
  vi.stubGlobal("Audio", class {
    constructor(url: string) {
      const audio = document.createElement("audio");
      audio.src = url;
      audio.play = async () => { heard.push(audio); };
      audio.pause = vi.fn();
      return audio;
    }
  });
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  await act(async () => { root.render(createElement(ProjectEditor, { pid: "book", onBack: vi.fn() })); });
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  heard.length = 0;
  localStorage.removeItem(CONTINUOUS_KEY);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("the editor's continuous playback switch", () => {
  it("starts at the first ready take, crosses a gap and stale take, and ends without synthesis", async () => {
    await click("transport.continuous");
    expect(localStorage.getItem(CONTINUOUS_KEY)).toBe("1");
    await click("transport.fromStart");
    await advance(0);
    expect(heard[0].src).toContain("a.flac");
    await finish();
    await advance(299);
    expect(heard).toHaveLength(1);
    await advance(1);
    expect(heard[1].src).toContain("b.flac");
    await finish();
    await advance(500);
    expect(heard).toHaveLength(2);
    expect(speechApi.synth).not.toHaveBeenCalled();
  });

  it("continues from a row unless switched off during the inter-block pause", async () => {
    await click("transport.continuous");
    await click("speech.play", "#block-a");
    await advance(0);
    await finish();
    await advance(100);
    await click("transport.continuous");
    await advance(400);
    expect(heard).toHaveLength(1);
    await click("transport.continuous");
    await click("speech.play", "#block-a");
    await advance(0);
    await finish();
    await advance(300);
    expect(heard[2].src).toContain("b.flac");
    expect(speechApi.synth).not.toHaveBeenCalled();
  });

  it("applies the switch during a row listen, including when switched off again", async () => {
    await click("speech.play", "#block-a");
    await finish();
    await advance(500);
    expect(heard).toHaveLength(1);
    await click("speech.play", "#block-a");
    await click("transport.continuous");
    await finish();
    await advance(300);
    expect(heard[2].src).toContain("b.flac");
    await finish();
    await click("speech.play", "#block-a");
    await advance(0);
    await click("transport.continuous");
    await finish();
    await advance(500);
    expect(heard).toHaveLength(4);
    expect(speechApi.synth).not.toHaveBeenCalled();
  });
});

describe("listening to blocks with quality errors", () => {
  beforeEach(async () => {
    project = speechProject({
      settings: baseProject.settings,
      chapters: [chapter("ch", [
        ready("65"),
        block("66", { text: "Три,", active: 7, pause_ms: 185, takes: [take(1), take(7, { key: "66", file: "66-7.flac", duration: 0.55725 })] }),
        block("missing"), ready("67"),
      ])],
      status: {
        "65": { state: "ready", key: "65" }, "66": { state: "failed", key: "66" },
        missing: { state: "failed", key: "missing" }, "67": { state: "ready", key: "67" },
      },
    });
    await act(async () => { root.render(createElement(ProjectEditor, { pid: "book", onBack: vi.fn() })); });
  });

  it("plays 65, the active take of 66 and 67, skipping only the failure without audio", async () => {
    await click("transport.continuous");
    await click("speech.play", "#block-65");
    await advance(0);
    expect(heard[0].src).toContain("65.flac");
    await finish();
    await advance(300);
    expect(heard[1].src).toContain("66-7.flac");
    const slider = host.querySelector<HTMLInputElement>(`input[aria-label="${i18n.t("transport.position")}"]`)!;
    expect(Number(slider.max)).toBeCloseTo(2 + 0.3 + 0.55725 + 0.185 + 2, 5);
    await finish();
    await advance(184);
    expect(heard).toHaveLength(2);
    await advance(1);
    expect(heard[2].src).toContain("67.flac");
    await finish();
    await advance(500);
    expect(heard).toHaveLength(3);
    expect(speechApi.synth).not.toHaveBeenCalled();
    expect(edit).not.toHaveBeenCalled();
  });

  it("skips the previous script when starting continuous playback on a failed replacement", async () => {
    project = { ...project, status: { ...project.status, "66": { state: "failed", key: "new-script" } } };
    await act(async () => { root.render(createElement(ProjectEditor, { pid: "book", onBack: vi.fn() })); });
    await click("transport.continuous");
    await click("speech.play", "#block-66");
    await advance(0);
    expect(heard.map((audio) => audio.src)).toEqual([expect.stringContaining("67.flac")]);
    expect(speechApi.synth).not.toHaveBeenCalled();
    await finish();
    await click("transport.continuous");
    await click("speech.play", "#block-66");
    expect(heard[1].src).toContain("66-7.flac");
  });

  it("plays the selected failed take once from the transport without retrying synthesis", async () => {
    await act(async () => { host.querySelector<HTMLElement>("#block-66")!.click(); });
    await click("transport.fromSelected");
    await advance(0);
    expect(heard[0].src).toContain("66-7.flac");
    await finish();
    await advance(500);
    expect(heard).toHaveLength(1);
    expect(speechApi.synth).not.toHaveBeenCalled();
  });

  it("starts on a failed row and continues only when the switch is on", async () => {
    await click("speech.play", "#block-66");
    await finish();
    await advance(500);
    expect(heard).toHaveLength(1);
    await click("transport.continuous");
    await click("speech.play", "#block-66");
    await advance(0);
    expect(heard[1].src).toContain("66-7.flac");
    await finish();
    await advance(185);
    expect(heard[2].src).toContain("67.flac");
    expect(speechApi.synth).not.toHaveBeenCalled();
  });
});

function deferred<T>() {
  let resolve!: (result: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

describe("reconnecting the editor to synthesis", () => {
  const running: JobSnapshot = {
    id: "live", pid: "book", kind: "synth", status: "running", stage: "speech_synth", msg: "1/2", pct: 0,
  };
  const render = async () => act(async () => {
    root.render(createElement("div", null, createElement(StatusBar), createElement(ProjectEditor, { pid: "book", onBack: vi.fn() })));
  });
  beforeEach(() => {
    vi.spyOn(journalApi, "read").mockResolvedValue([]);
    vi.spyOn(speechApi, "queue").mockResolvedValue({ queue: [] });
    useStore.setState({ progress: { stage: "", pct: null, msg: "", since: 0, eta: null } });
  });
  it("restores a running job before its first event and shows project totals, including failed takes", async () => {
    const start = Date.now() - 30000;
    vi.mocked(api.jobs).mockResolvedValue({ jobs: [
      { ...running, id: "other", pid: "other" }, { ...running, id: "later", status: "queued" }, { ...running, started_at: start },
    ], project_job: null });
    const done = deferred<unknown>();
    let send!: (e: JobEvent) => void;
    vi.spyOn(api, "watchJob").mockImplementation((_id, cb) => { send = cb; return done.promise; });
    project = { ...baseProject, status: { ...baseProject.status, a: { state: "failed", key: "a" },
      intro: { state: "skipped", key: "" }, end: { state: "failed", key: "" } } };
    await render();
    expect(api.watchJob).toHaveBeenCalledWith("live", expect.any(Function));
    expect(useStore.getState().progress).toMatchObject({ jobId: "live", stage: "speech_synth", since: start });
    const status = () => host.querySelector('[role="status"]')?.textContent;
    expect(status()).toContain(i18n.t("speech.readyOf", { ready: 2, total: 5 }));
    expect(status()).toContain((0.4).toLocaleString(i18n.language, { style: "percent" }));
    await act(async () => { send({ type: "progress", stage: "speech_block_done" }); });
    expect(useStore.getState().progress).toMatchObject({ stage: "speech_synth", since: start, msg: "1/2" });
    expect(status()).toContain(i18n.t("speech.readyOf", { ready: 2, total: 5 }));
    const joined = followJob("live", "synth");
    expect(api.watchJob).toHaveBeenCalledTimes(1);
    await act(async () => { send({ type: "progress", stage: "speech_synth", pct: 50, msg: "2/2" }); });
    expect(useStore.getState().progress).toMatchObject({ since: start, eta: 30 });
    await act(async () => { send({ type: "progress", stage: "speech_block_done" }); });
    expect(useStore.getState().progress).toMatchObject({ since: start, eta: 30, pct: 50, msg: "2/2" });
    project = { ...project, status: { ...project.status, old: { state: "ready", key: "old" } } };
    await render();
    expect(status()).toContain(i18n.t("speech.readyOf", { ready: 3, total: 5 }));
    await act(async () => { send({ type: "progress", stage: "speech_qc", msg: "QC" }); });
    expect(status()).toContain("QC");
    await act(async () => { done.resolve({}); await joined; });
    expect(useStore.getState().speechProgress).toBeNull();
    expect(useStore.getState().progress.stage).toBe("done");
    expect(speechApi.synth).not.toHaveBeenCalled();
  });

  it("uses a progress poll on disconnect without rolling back a newer stream event", async () => {
    const stream = { onerror: () => {}, onmessage: vi.fn<(event: { data: string }) => void>(), close: vi.fn() };
    vi.stubGlobal("EventSource", class { constructor() { return stream; } });
    const pending = deferred<Response>();
    vi.stubGlobal("fetch", vi.fn().mockResolvedValueOnce(Response.json(running)).mockReturnValueOnce(pending.promise));
    const onProgress = vi.fn();
    const watching = api.watchJob("live", onProgress);
    stream.onerror();
    await advance(1);
    expect(onProgress).toHaveBeenCalledWith({ type: "progress", stage: "speech_synth", msg: "1/2", pct: 0 });
    stream.onerror();
    stream.onmessage({ data: JSON.stringify({ type: "progress", stage: "speech_synth", msg: "2/2", pct: 50 }) });
    pending.resolve(Response.json(running));
    await advance(1);
    expect(onProgress).toHaveBeenCalledTimes(2);
    stream.onmessage({ data: JSON.stringify({ type: "done", result: 2 }) });
    expect(await watching).toBe(2);
    expect(stream.close).toHaveBeenCalledTimes(1);
  });

  it("keeps running progress while a different project's synthesis is queued", async () => {
    const started = Date.now() - 30000;
    const done = deferred<unknown>();
    const queued = deferred<unknown>();
    const send = new Map<string, (e: JobEvent) => void>();
    vi.spyOn(api, "watchJob").mockImplementation((id, callback) => {
      send.set(id, callback);
      return id === running.id ? done.promise : queued.promise;
    });
    const watching = followJob(running.id, "synth", { ...running, pct: 50, started_at: started });
    const waiting = followJob("waiting", "synth");
    send.get("waiting")!({ type: "queued", position: 1 });
    expect(useStore.getState().progress).toMatchObject({ jobId: running.id, stage: "speech_synth", since: started, eta: 30 });
    await act(async () => { done.resolve({}); await watching; });
    send.get("waiting")!({ type: "running" });
    send.get("waiting")!({ type: "progress", stage: "speech_synth", msg: "1/8", pct: 0 });
    expect(useStore.getState().progress).toMatchObject({ jobId: "waiting", stage: "speech_synth", msg: "1/8" });
    await act(async () => { queued.resolve({}); await waiting; });
  });

  it("does not let a late jobs response replace a newer live job", async () => {
    const list = deferred<Awaited<ReturnType<typeof api.jobs>>>();
    vi.mocked(api.jobs).mockReturnValue(list.promise);
    const done = deferred<unknown>();
    vi.spyOn(api, "watchJob").mockReturnValue(done.promise);
    await render();
    await act(async () => {
      window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { kind: "synth", job_id: "next", pid: "book" } }));
      list.resolve({ jobs: [running], project_job: null });
    });
    expect(api.watchJob).toHaveBeenCalledTimes(1);
    expect(useStore.getState().speechProgress?.jobId).toBe("next");
    await act(async () => { done.resolve({}); });
  });
});

describe("the block delivery menu", () => {
  const open = async () => {
    await act(async () => {
      host.querySelector("#block-a")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    const item = [...host.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find((b) => b.textContent === i18n.t("speech.deliveryMenu"));
    expect(item?.disabled).toBe(false);
    await act(async () => { item!.click(); });
  };
  const press = async (selector: string) => act(async () => {
    host.querySelector<HTMLButtonElement>('[role="dialog"] ' + selector)!.click();
  });

  it("can cancel a draft without changing a take or synthesizing", async () => {
    await open();
    await press('[title="[pause 500ms]"]');
    await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    expect(host.querySelector('[role="dialog"]')).toBeNull();
    expect(edit).not.toHaveBeenCalled();
    expect(speechApi.synth).not.toHaveBeenCalled();
  });

  it("applies the engine cue, scoped tempo and expression only to the clicked block in one edit", async () => {
    await open();
    const text = host.querySelector<HTMLTextAreaElement>("#delivery-words")!;
    text.setSelectionRange(0, 1);
    await press('[title="[rate:0.9]"]');
    expect(text.value).toBe("[rate:0.9]a[rate:1]");
    text.setSelectionRange(0, 0);
    await press('[title="[laughs]"]');
    const warm = [...host.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')].find((b) => b.textContent === i18n.t("speech.deliveryCues.warm"));
    await act(async () => { warm!.click(); });
    await press('button[type="submit"]');
    expect(edit).toHaveBeenCalledTimes(1);
    const result = edit.mock.calls[0][0](structuredClone(project));
    expect(result.chapters[0].blocks[1]).toMatchObject({ text: "[laughs] [rate:0.9]a[rate:1]", direction: i18n.t("speech.deliveryCues.warm") });
    expect(result.chapters[0].blocks[4]).toEqual(project.chapters[0].blocks[4]);
    expect(speechApi.synth).not.toHaveBeenCalled();
  });
});
