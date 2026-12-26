import { act, createElement, useEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../src/lib/api";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import type { Block, QcSettings, SpeechParams, SpeechProject, SpeechSettings, Take } from "../src/lib/speech";
import { useSpeechProject } from "../src/lib/useSpeechProject";

/** The saves of the window, driven by the test: `get` answers with the server's copy, `put` records what was sent. */
const speech = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn(), getRev: undefined as number | undefined, putRev: undefined as number | undefined }));
vi.mock("../src/lib/speech", () => ({ speechApi: {
  getWithRev: async (pid: string) => ({ project: await speech.get(pid), rev: speech.getRev }),
  putWithRev: async (pid: string, project: unknown) => ({ project: await speech.put(pid, project), rev: speech.putRev }),
}, engineOf: () => "higgs" }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const take = (n: number): Take => ({
  n, file: `take-${n}.flac`, duration: 2, seed: n, temperature: 1, key: `k${n}`, created: 0, source: "synth",
  synth_secs: 1, retried: [], qc: null, cost: null, estimate: null, text: "one", direction: "", fit_stretch: 1,
  fit_lead: 0, fit_over: false,
});

const block = (id: string, text: string, takes: Take[] = []): Block => ({
  id, speaker: "Анна", voice: null, text, direction: "", pause_ms: null, hidden: false, takes, active: takes.length ? 1 : null,
  pinned: null, error: null, note: "", marker: "", start: null, end: null,
});

const params = (temperature = 1): SpeechParams => ({
  temperature, top_k: 50, top_p: 0.95, seed_mode: "random", seed: 42, max_tokens: 0, steps: 8, speed: 1,
});
const qc = (takes = 1): QcSettings => ({ asr_check: false, strictness: "normal", takes, similarity: false, heuristics: ["defect"] });
const settings = (over: Partial<SpeechSettings> = {}): SpeechSettings => ({
  lang: "ru", engine: "higgs", params: params(), voice: null, pause_same_ms: 300, pause_switch_ms: 600, loudness: "video",
  qc: qc(), auto_stress: true, normalize: true, normalize_off: [], timeline: false, max_stretch: 1.25,
  lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true, level_pieces: true,
  autoplay: false, cloud_model: "", cloud_voice: "", cloud_values: {}, lang_voices: {}, one_voice: false, ...over,
});

function project(blocks: Block[], extra: Partial<SpeechProject> = {}): SpeechProject {
  return {
    kind: "speech", version: 1, name: "Книга", created: 0, settings: settings(),
    cast: {}, chapters: [{ id: "c", title: "", blocks }], dictionary: [], ...extra,
  };
}

/** The text of the book's first block, as it goes into a PUT. */
const firstText = (p: SpeechProject) => p.chapters[0].blocks[0].text;
/** The numbers of the first block's takes, as they go into a PUT. */
const firstTakeNumbers = (p: SpeechProject) => p.chapters[0].blocks[0].takes.map((t) => t.n);

type Api = ReturnType<typeof useSpeechProject>;
let api: Api | null = null;
function Probe() {
  const value = useSpeechProject("p1");
  useEffect(() => { api = value; });
  return null;
}

let root: Root;
let container: HTMLElement;

beforeEach(() => {
  speech.get.mockReset();
  speech.put.mockReset();
  speech.getRev = undefined;
  speech.putRev = undefined;
  api = null;
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  container.remove();
});

/** Lets the promises a save makes settle and React install their state. */
const tick = () => act(async () => { await Promise.resolve(); await Promise.resolve(); await Promise.resolve(); });

async function render() {
  await act(async () => { root.render(createElement(Probe)); });
  await tick();
  expect(api?.project).not.toBeNull();
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

describe("saves of the window", () => {
  it("strict flush rejects a failed save so a dependent recording import can stop", async () => {
    const base = project([block("a", "one", [take(1)])]);
    speech.get.mockResolvedValue(base);
    speech.put.mockRejectedValueOnce(new Error("the studio did not answer"));
    await render();
    await act(async () => { api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "two", [take(1)])] }] })); });
    await expect(act(async () => { await api!.flushStrict(); })).rejects.toThrow("the studio did not answer");
  });

  it("waits for a newer queued save rather than reporting an older PUT failure", async () => {
    const base = project([block("a", "one", [take(1)])]);
    const newer = project([block("a", "three", [take(1)])]);
    const firstPut = deferred<SpeechProject>();
    const secondPut = deferred<SpeechProject>();
    speech.get.mockResolvedValue(base);
    speech.put.mockImplementationOnce(() => firstPut.promise).mockImplementationOnce(() => secondPut.promise);
    await render();
    await act(async () => { api!.edit((p) => ({ ...p, chapters: project([block("a", "two", [take(1)])]).chapters })); });
    let firstFlush!: Promise<void>;
    let firstResult = "pending";
    await act(async () => {
      firstFlush = api!.flushStrict().then(() => { firstResult = "saved"; }, () => { firstResult = "failed"; });
    });
    expect(speech.put).toHaveBeenCalledTimes(1);
    await act(async () => { api!.edit((p) => ({ ...p, chapters: newer.chapters })); });
    let secondFlush!: Promise<void>;
    await act(async () => { secondFlush = api!.flush(); });
    expect(speech.put).toHaveBeenCalledTimes(1);

    await act(async () => { firstPut.reject(new Error("the older write failed")); });
    await tick();
    const whileNewerPending = { error: api!.error, result: firstResult };
    expect(speech.put).toHaveBeenCalledTimes(2);
    expect(firstText(speech.put.mock.calls[1][1] as SpeechProject)).toBe("three");

    await act(async () => { secondPut.resolve(newer); await Promise.all([firstFlush, secondFlush]); });
    expect(whileNewerPending).toEqual({ error: null, result: "pending" });
    expect(firstResult).toBe("saved");
    expect(firstText(api!.project!)).toBe("three");
  });

  it("a flush waits for the save on its way and for the one queued behind it", async () => {
    const base = project([block("a", "one", [take(1)])]);
    speech.get.mockResolvedValue(base);
    speech.put.mockImplementation(async (_pid: string, p: SpeechProject) => p);
    await render();
    // The first save stays on its way until the test lets it go: the second flush must not run a PUT of its own
    // before that save has settled, and must not resolve while the queued save is still to be made.
    const firstPut = deferred<SpeechProject>();
    speech.put.mockImplementationOnce(() => firstPut.promise);
    await act(async () => { api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "two", [take(1)])] }] })); });
    let firstFlush!: Promise<void>;
    await act(async () => { firstFlush = api!.flush(); });
    expect(speech.put).toHaveBeenCalledTimes(1);
    await act(async () => { api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "three", [take(1)])] }] })); });
    let secondFlush!: Promise<void>;
    let secondResolved = false;
    await act(async () => { secondFlush = api!.flush().then(() => { secondResolved = true; }); });
    expect(secondResolved).toBe(false);
    expect(speech.put).toHaveBeenCalledTimes(1);
    await act(async () => { firstPut.resolve(base); await firstFlush; });
    await act(async () => { await secondFlush; });
    expect(secondResolved).toBe(true);
    expect(speech.put).toHaveBeenCalledTimes(2);
    // The queued save sent the copy with the newest typing, not the one the first save had already written.
    expect(firstText(speech.put.mock.calls[1][1] as SpeechProject)).toBe("three");
  });

  it("after a merge that read the server and then failed, the next save reads again and keeps the takes saved meanwhile", async () => {
    const base = project([block("a", "one", [take(1)])]);
    // The job voiced take 2 while the window changed the text of the block.
    const server = project([{ ...block("a", "one", [take(1), take(2)]), active: 2 }], { status: { a: { state: "ready", key: "k2" } } });
    speech.get.mockResolvedValueOnce(base).mockResolvedValue(server);
    speech.put.mockImplementation(async (_pid: string, p: SpeechProject) => p);
    speech.put
      .mockRejectedValueOnce(new ApiError("project_changed", "revision 2"))
      // The merge read the server's answer and then the PUT failed: the window keeps its copy, the server's revision
      // has moved past it, and a plain PUT of that copy would be accepted over the job's take.
      .mockRejectedValueOnce(new Error("the studio did not answer"));
    await render();
    await act(async () => { api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "two", [take(1)])] }] })); });
    await act(async () => { await api!.flush(); });
    await tick();
    expect(api!.error).toBeTruthy();
    expect(firstText(api!.project!)).toBe("two");
    expect(firstTakeNumbers(api!.project!)).toEqual([1, 2]);
    // The next save must read the server again and merge onto it: the takes it saved meanwhile stay, the window's text
    // wins, and no stale copy is PUT as a plain save in between.
    speech.get.mockClear();
    speech.put.mockClear();
    await act(async () => { await api!.flush(); });
    await tick();
    expect(api!.error).toBeNull();
    expect(speech.get).toHaveBeenCalledTimes(1);
    expect(speech.put).toHaveBeenCalledTimes(1);
    const sent = speech.put.mock.calls[0][1] as SpeechProject;
    expect(firstText(sent)).toBe("two");
    expect(firstTakeNumbers(sent)).toEqual([1, 2]);
    expect(speech.get.mock.invocationCallOrder[0]).toBeLessThan(speech.put.mock.invocationCallOrder[0]);
    expect(api!.project && firstTakeNumbers(api!.project)).toEqual([1, 2]);
  });

  it("clears the undo history when a change elsewhere arrives while a save is on its way", async () => {
    const base = project([block("a", "one", [take(1)])]);
    speech.get.mockResolvedValue(base);
    const onItsWay = deferred<SpeechProject>();
    speech.put.mockImplementationOnce(() => onItsWay.promise);
    await render();
    await act(async () => {
      api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "two", [take(1)])] }] }));
      api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "three", [take(1)])] }] }));
    });
    expect(api!.canUndo).toBe(true);
    // The save has sent the window's copy and stays on its way: a read waits for it, the history cannot.
    let flushing!: Promise<void>;
    await act(async () => { flushing = api!.flush(); });
    await act(async () => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p1", by: "agent" } }));
    });
    expect(api!.canUndo).toBe(false);
    expect(api!.canRedo).toBe(false);
    await act(async () => { onItsWay.resolve(base); await flushing; });
    await tick();
    // The read that followed the save did not bring a pre-notice snapshot back to undo.
    expect(api!.canUndo).toBe(false);
  });

  it("keeps typing that arrived while a read was on its way", async () => {
    const base = project([block("a", "one", [take(1)])]);
    speech.get.mockResolvedValue(base);
    speech.put.mockImplementation(async (_pid: string, p: SpeechProject) => p);
    await render();
    // The read of the server starts; the reader types before its answer comes back.
    const answer = deferred<SpeechProject>();
    speech.get.mockImplementationOnce(() => answer.promise);
    let reading!: Promise<SpeechProject | void>;
    await act(async () => { reading = api!.reload(); });
    await act(async () => { api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "two", [take(1)])] }] })); });
    await act(async () => { answer.resolve(project([block("a", "one", [take(1)])])); await reading; });
    await tick();
    // The pre-edit answer does not replace the typing, and the pending save writes the typed text.
    expect(firstText(api!.project!)).toBe("two");
  });

  it("does not let a reload race a queued save", async () => {
    const base = project([block("a", "one", [take(1)])]);
    speech.get.mockResolvedValue(base);
    const write = deferred<SpeechProject>();
    speech.put.mockImplementationOnce(() => write.promise);
    await render();
    await act(async () => { api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "two", [take(1)])] }] })); });
    let flushing!: Promise<void>;
    await act(async () => { flushing = api!.flush(); });
    expect(speech.put).toHaveBeenCalledTimes(1);
    speech.get.mockClear();
    await act(async () => { await api!.reload(); });
    expect(speech.get).not.toHaveBeenCalled();
    await act(async () => { write.resolve(project([block("a", "two", [take(1)])])); await flushing; });
    await tick();
    expect(speech.get).toHaveBeenCalledTimes(1);
    expect(firstText(api!.project!)).toBe("two");
  });

  it("keeps the acknowledged save when a deferred manual reload returns an older revision", async () => {
    const base = project([block("a", "one", [take(1)])]);
    speech.getRev = 1;
    speech.putRev = 2;
    speech.get.mockResolvedValueOnce(base).mockResolvedValueOnce(base);
    const write = deferred<SpeechProject>();
    speech.put.mockImplementationOnce(() => write.promise);
    await render();
    await act(async () => { api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "two", [take(1)])] }] })); });
    let flushing!: Promise<void>;
    await act(async () => { flushing = api!.flush(); });
    await act(async () => { await api!.reload(); });
    expect(speech.get).toHaveBeenCalledTimes(1);
    await act(async () => { write.resolve(project([block("a", "two", [take(1)])])); await flushing; });
    await tick();
    expect(speech.get).toHaveBeenCalledTimes(2);
    expect(firstText(api!.project!)).toBe("two");
  });

  it("accepts a newer revision from a deferred manual reload after a save", async () => {
    const base = project([block("a", "one", [take(1)])]);
    const remote = project([{ ...block("a", "server update", [take(1), take(2)]), active: 2 }]);
    speech.getRev = 1;
    speech.putRev = 2;
    speech.get.mockResolvedValueOnce(base).mockResolvedValueOnce(remote);
    const write = deferred<SpeechProject>();
    speech.put.mockImplementationOnce(() => write.promise);
    await render();
    await act(async () => { api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "two", [take(1)])] }] })); });
    let flushing!: Promise<void>;
    await act(async () => { flushing = api!.flush(); });
    await act(async () => { await api!.reload(); });
    speech.getRev = 3;
    await act(async () => { write.resolve(project([block("a", "two", [take(1)])])); await flushing; });
    await tick();
    expect(speech.get).toHaveBeenCalledTimes(2);
    expect(firstText(api!.project!)).toBe("server update");
  });

  it("puts the kept copy on the answer a partial recovery saved before it failed", async () => {
    const base = project([block("a", "one", [take(1)])]);
    // A job voiced take 2 while the window changed the text of the block.
    const server = project([{ ...block("a", "one", [take(1), take(2)]), active: 2 }], { status: { a: { state: "ready", key: "k2" } } });
    speech.get.mockResolvedValueOnce(base).mockResolvedValue(server);
    const mergedSave = deferred<SpeechProject>();
    let merged: SpeechProject | null = null;
    speech.put
      .mockRejectedValueOnce(new ApiError("project_changed", "revision 2"))
      // The first recovery pass saves the merged answer; typing arrives before it settles, and the second pass fails.
      .mockImplementationOnce((_pid: string, sent: SpeechProject) => { merged = sent; return mergedSave.promise; })
      .mockRejectedValueOnce(new Error("the studio did not answer"));
    await render();
    await act(async () => { api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "two", [take(1)])] }] })); });
    let flushing!: Promise<void>;
    await act(async () => { flushing = api!.flush(); });
    await act(async () => { api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "three", [take(1)])] }] })); });
    expect(merged).not.toBeNull();
    await act(async () => { mergedSave.resolve(merged!); await flushing; });
    await act(async () => { await api!.flush(); });
    await tick();
    expect(api!.error).toBeTruthy();
    // The kept copy holds the typing and the take the merge had just saved: the next attempt must not read the take
    // the server saved meanwhile as a local reversion and overwrite it.
    expect(firstText(api!.project!)).toBe("three");
    expect(firstTakeNumbers(api!.project!)).toEqual([1, 2]);
  });
});
