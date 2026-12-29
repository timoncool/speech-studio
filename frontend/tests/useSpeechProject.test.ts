import "./support/initialLanguage";
import { act, createElement, useEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError, resetProjectRevisions, WINDOW_ID } from "../src/lib/api";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import type { Block, QcSettings, SpeechParams, SpeechProject, SpeechSettings, Take } from "../src/lib/speech";
import { managedTakeState, speechApi } from "../src/lib/speech";
import { acceptDirectorSnapshot, useSpeechProject } from "../src/lib/useSpeechProject";

/** The saves of the window, driven by the test: `get` answers with the server's copy, `put` records what was sent. */
const speech = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn() }));
vi.mock("../src/lib/speech", async (importOriginal) => {
  const { managedTakeProjection, managedTakeState, sameRecording, speechApi } = await importOriginal<typeof import("../src/lib/speech")>();
  return { managedTakeProjection, managedTakeState, sameRecording, speechApi: { ...speechApi, get: speech.get, put: speech.put }, engineOf: () => "higgs" };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const take = (n: number): Take => ({
  n, file: `take-${n}.flac`, duration: 2, seed: n, temperature: 1, key: `k${n}`, created: 0, source: "synth",
  synth_secs: 1, retried: [], qc: null, cost: null, estimate: null, text: "one", direction: "", fit_stretch: 1,
  fit_lead: 0, fit_over: false,
});

const block = (id: string, text: string, takes: Take[] = []): Block => ({
  id, speaker: "РђРЅРЅР°", voice: null, text, direction: "", pause_ms: null, hidden: false, takes, active: takes.length ? 1 : null,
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
    kind: "speech", version: 1, name: "РљРЅРёРіР°", created: 0, settings: settings(),
    cast: {}, chapters: [{ id: "c", title: "", blocks }], dictionary: [], ...extra,
  };
}

/** The text of the book's first block, as it goes into a PUT. */
const firstText = (p: SpeechProject) => p.chapters[0].blocks[0].text;
/** The numbers of the first block's takes, as they go into a PUT. */
const firstTakeNumbers = (p: SpeechProject) => p.chapters[0].blocks[0].takes.map((t) => t.n);

type Api = ReturnType<typeof useSpeechProject>;
let api: Api | null = null;
function Probe({ pid = "p1" }: { pid?: string }) {
  const value = useSpeechProject(pid);
  useEffect(() => { api = value; });
  return null;
}

let root: Root;
let container: HTMLElement;

beforeEach(() => {
  speech.get.mockReset();
  speech.put.mockReset();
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

describe("managed recordings across saves", () => {
  const state = { block_id: "a", take: 1, plan_id: "plan", recipe_hash: "hash", managed: true };
  const historical = { ...state, take: 2, managed: false, reason: "history" };
  const linked = project([block("a", "one", [take(1), take(2)])], {
    _managed_takes: [state, historical],
    performance: { schema: 1, takes: [{
      blockId: "a", take: 1, planId: "plan", recipeHash: "hash", renderKey: "render", targetKey: "target",
      evaluatorVersion: "1", before: {}, after: {}, reasons: [], qc: "passed", reproducible: true,
    }] },
  });
  const unlinked = { ...state, managed: false, reason: "unlinked" };
  const free: SpeechProject = {
    ...linked, _managed_takes: [unlinked, historical],
    performance: { schema: 1, takes: [
      { ...linked.performance!.takes![0], reproducible: false, reasons: ["author_unlinked"] },
    ] },
  };
  function expectUnlinked(book: SpeechProject) {
    expect(book._managed_takes).toStrictEqual([unlinked, historical]);
    expect(managedTakeState(book, "a", 1)).toBeNull();
    expect(managedTakeState(book, "a", 2)).toEqual(historical);
    expect(book.performance).toStrictEqual(free.performance);
    expect(book.chapters[0].blocks[0].takes).toEqual(linked.chapters[0].blocks[0].takes);
  }
  const request = vi.fn<typeof fetch>();
  const reply = (rev: number, body: SpeechProject) => Response.json(body, { headers: { "x-project-rev": String(rev) } });

  beforeEach(async () => {
    resetProjectRevisions();
    const actual = await vi.importActual<typeof import("../src/lib/speech")>("../src/lib/speech");
    speech.get.mockImplementation(actual.speechApi.get);
    speech.put.mockImplementation(actual.speechApi.put);
    vi.stubGlobal("fetch", request.mockReset().mockResolvedValueOnce(reply(1, linked)));
    await render();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    resetProjectRevisions();
  });

  it.each([
    { mismatch: "missing target", entries: [historical] },
    { mismatch: "different plan", entries: [{ ...unlinked, plan_id: "other" }, historical] },
    { mismatch: "different recipe", entries: [{ ...unlinked, recipe_hash: "other" }, historical] },
  ])("does not acknowledge unlink with a $mismatch in the refreshed projection", async ({ entries }) => {
    const inconsistent = { ...free, _managed_takes: entries };
    request.mockResolvedValueOnce(reply(2, inconsistent)).mockResolvedValueOnce(reply(2, inconsistent));
    await act(async () => {
      await expect(api!.unlinkManaged(state, "request", async () => ({
        unlinked: true, block_id: "a", take: 1,
      }))).rejects.toThrow();
    });
    expect(api!.conflict?.kind).toBe("unknownWrite");
    expect(managedTakeState(api!.project!, "a", 1)).toEqual(state);
    expect(speech.put).not.toHaveBeenCalled();
  });

  it("retries a second editor's deferred edit after unlink and reopens with both recordings", async () => {
    let author!: Api;
    function Author() {
      const editor = useSpeechProject("p1");
      useEffect(() => { author = editor; });
      return null;
    }
    // Mount the second editor after the first GET has settled: both share the test window's revision cache.
    const authorRoot = createRoot(document.createElement("div"));
    request.mockResolvedValueOnce(reply(1, linked));
    await act(async () => { authorRoot.render(createElement(Author)); });
    await tick();
    act(() => api!.edit(book => ({ ...book, name: "draft", performance: { ...book.performance!, styles: [] } })));
    request.mockResolvedValueOnce(reply(2, free));
    try {
      await act(async () => {
        await author.unlinkManaged(state, "request", async () => ({ unlinked: true, block_id: "a", take: 1 }));
      });
      expectUnlinked(author.project!);
    } finally {
      await act(async () => { authorRoot.unmount(); });
    }
    const delayed = deferred<Response>();
    request.mockReturnValueOnce(delayed.promise).mockResolvedValueOnce(reply(2, free));
    let stored!: SpeechProject;
    request.mockImplementationOnce(async (_, init) => {
      stored = JSON.parse(String(init!.body));
      return reply(3, { ...stored, _managed_takes: free._managed_takes });
    });
    await act(async () => {
      const saving = api!.flushStrict();
      await Promise.resolve();
      delayed.resolve(Response.json({ error: "project_changed" }, { status: 409 }));
      await saving;
    });
    expect(speech.put.mock.calls.map(call => call[2])).toEqual([1, 2]);
    expect(speech.put.mock.calls[0][1].performance).toStrictEqual(linked.performance);
    expect(stored).not.toHaveProperty("_managed_takes");
    expect(stored.performance).toStrictEqual(free.performance);
    expect(stored.name).toBe("draft");
    expectUnlinked(api!.project!);
    request.mockResolvedValueOnce(reply(3, { ...stored, _managed_takes: free._managed_takes }));
    await act(async () => { root.render(null); });
    await render();
    expect(request.mock.calls.at(-1)![1]?.method ?? "GET").toBe("GET");
    expectUnlinked(api!.project!);
  });

  it("keeps the acknowledged unlink through a queued edit and undo", async () => {
    const delayed = deferred<Response>();
    request.mockReturnValueOnce(delayed.promise);
    let saving!: Promise<void>;
    await act(async () => {
      api!.edit(book => ({ ...book, name: "first" }));
      saving = api!.flush();
    });
    await act(async () => {
      api!.edit(book => ({ ...book, name: "second", performance: { ...book.performance!, styles: [] } }));
      delayed.resolve(reply(2, { ...free, name: "first" }));
      await saving;
    });
    expect(api!.project!.name).toBe("second");
    expectUnlinked(api!.project!);
    request.mockResolvedValueOnce(reply(3, { ...free, name: "second" }));
    await act(async () => { await api!.flushStrict(); });
    expect(JSON.parse(String(request.mock.calls.at(-1)![1]!.body)).performance).toStrictEqual(free.performance);
    request.mockResolvedValueOnce(reply(4, { ...free, name: "first" }));
    await act(async () => {
      api!.undo();
      await api!.flushStrict();
    });
    expect(JSON.parse(String(request.mock.calls.at(-1)![1]!.body)).performance).toStrictEqual(free.performance);
    expectUnlinked(api!.project!);
    expect(api!.project!.name).toBe("first");
    expect(api!.canRedo).toBe(true);
  });
});

describe("director snapshots", () => {
  type DirectorFixture = {
    annotations: {
      id: string; chapter: string; start_id: string; end_id: string;
      intent: { kind: "note"; text: string } | { kind: "tempo"; target_wpm: number };
    }[];
    decisions: { a?: { decision: "accept" | "fix" | "dismiss"; remark: string | null } };
  };
  type BookSnapshot = SpeechProject & { director?: DirectorFixture };
  const retainedGet = speechApi.get;
  const request = vi.fn<typeof fetch>();
  const reply = (rev: number, body: BookSnapshot) =>
    Response.json(body, { headers: { "x-project-rev": String(rev) } });
  const annotations: DirectorFixture["annotations"] = [{ id: "old", chapter: "c", start_id: "a", end_id: "a", intent: { kind: "note", text: "calm" } }];
  const decision: DirectorFixture = { annotations, decisions: { a: { decision: "accept", remark: null } } };
  const original = { ...project([block("a", "one")]), director: { annotations, decisions: {} } };

  beforeEach(async () => {
    resetProjectRevisions();
    const { speechApi } = await vi.importActual<typeof import("../src/lib/speech")>("../src/lib/speech");
    speech.get.mockImplementation(speechApi.get);
    speech.put.mockImplementation(speechApi.put);
    vi.stubGlobal("fetch", request.mockReset().mockResolvedValueOnce(reply(1, original)));
    await render();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    resetProjectRevisions();
  });

  async function read(rev: number, body: BookSnapshot, pid = "p1"): Promise<SpeechProject> {
    request.mockResolvedValueOnce(reply(rev, body));
    return speechApi.get(pid);
  }

  function type(text: string) {
    api!.edit(book => {
      book.chapters[0].blocks[0].text = text;
      return book;
    });
  }

  async function write(base: number, change: () => void, text: string, director: unknown) {
    request.mockImplementationOnce(async (_url, init) => {
      const saved = { ...JSON.parse(String(init?.body)), director };
      return reply(base + 1, saved);
    });
    await act(async () => { change(); await api!.flushStrict(); });
    const init = request.mock.calls.at(-1)![1]!;
    expect(init.method).toBe("PUT");
    expect(new Headers(init.headers).get("x-project-rev")).toBe(String(base));
    const sent = JSON.parse(String(init.body));
    expect(firstText(sent)).toBe(text);
    expect(sent.director).toEqual(director);
  }

  it("keeps both history stacks on the new base, including after removing director data", async () => {
    await write(1, () => { type("draft"); type("two"); }, "two", original.director);
    await write(2, () => type("three"), "three", original.director);
    await write(3, api!.undo, "two", original.director);
    const prior = api!.project!;
    const updated = { ...prior, director: decision };
    const fresh = await read(5, updated);
    await act(async () => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p1", by: `window:${WINDOW_ID}` } }));
      expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(true);
    });
    expect(api!.project).toBe(fresh);
    expect(api!.isDiagnosticCurrent()).toBe(true);
    expect(api!.canRedo).toBe(true);
    await write(5, api!.undo, "one", decision);
    expect(api!.canUndo).toBe(false);
    await write(6, api!.redo, "two", decision);
    await write(7, api!.redo, "three", decision);
    await write(8, api!.undo, "two", decision);
    const removed = { ...api!.project!, director: undefined };
    const clean = await read(10, removed);
    await act(async () => { expect(acceptDirectorSnapshot("p1", api!.project!, clean)).toBe(true); });
    await write(10, api!.redo, "three", undefined);
    await write(11, api!.undo, "two", undefined);
    await write(12, api!.undo, "one", undefined);
    expect(api!.canUndo).toBe(false);
  });

  it("rejects unsigned, foreign, superseded and non-adjacent answers without replacing the book", async () => {
    const prior = api!.project!;
    const updated = { ...prior, director: decision };
    expect(acceptDirectorSnapshot("p1", prior, await read(2, updated, "p2"))).toBe(false);
    const late = await read(2, updated);
    const current = await read(2, updated);
    expect(acceptDirectorSnapshot("p1", prior, late)).toBe(false);
    expect(acceptDirectorSnapshot("p1", prior, structuredClone(current))).toBe(false);
    expect(acceptDirectorSnapshot("p1", structuredClone(prior), current)).toBe(false);
    expect(acceptDirectorSnapshot("p2", prior, current)).toBe(false);
    expect(acceptDirectorSnapshot("p1", prior, await read(2, prior))).toBe(false);
    expect(acceptDirectorSnapshot("p1", prior, await read(2, { ...updated, name: "other" }))).toBe(false);
    expect(acceptDirectorSnapshot("p1", prior, await read(4, updated))).toBe(false);
    expect(api!.project).toBe(prior);
    expect(speech.put).not.toHaveBeenCalled();
  });

  it("checks the GET origin even when both books have the same cached revision", async () => {
    const prior = api!.project!;
    const updated = { ...prior, director: decision };
    const own = await read(2, updated);
    const foreign = await read(2, updated, "p2");
    expect(acceptDirectorSnapshot("p1", prior, foreign)).toBe(false);
    expect(api!.project).toBe(prior);
    await act(async () => { expect(acceptDirectorSnapshot("p1", prior, own)).toBe(true); });
    expect(api!.project).toBe(own);
  });

  it("rejects malformed GET results before reading director data", async () => {
    const prior = api!.project!;
    for (const body of [null, false, 42, "invalid", { kind: "speech" }]) {
      request.mockResolvedValueOnce(Response.json(body, { headers: { "x-project-rev": "2" } }));
      const fresh = await speechApi.get("p1");
      expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
      expect(api!.project).toBe(prior);
    }
    expect(speech.put).not.toHaveBeenCalled();
  });

  it.each([true, false])("waits for overlapping GETs and only accepts the last started one (first finishes first: %s)", async firstWins => {
    const prior = api!.project!;
    const first = deferred<Response>();
    const second = deferred<Response>();
    request.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
    const earlier = retainedGet("p1");
    const later = speechApi.get("p1");
    const updated = { ...prior, director: decision };
    (firstWins ? first : second).resolve(reply(2, updated));
    expect(acceptDirectorSnapshot("p1", prior, await (firstWins ? earlier : later))).toBe(false);
    expect(api!.project).toBe(prior);
    (firstWins ? second : first).resolve(reply(2, updated));
    const [old, fresh] = await Promise.all([earlier, later]);
    expect(acceptDirectorSnapshot("p1", prior, old)).toBe(false);
    await act(async () => { expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(true); });
  });

  it("rejects the candidate when an earlier GET finishes last with a higher revision", async () => {
    const prior = api!.project!;
    const delayed = deferred<Response>();
    request.mockReturnValueOnce(delayed.promise);
    const earlier = retainedGet("p1");
    const fresh = await read(2, { ...prior, director: decision });
    delayed.resolve(reply(3, { ...prior, name: "external edit" }));
    await earlier;
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    expect(api!.project).toBe(prior);
  });

  it("blocks a director change while another editor has unsaved typing", async () => {
    const prior = api!.project!;
    const second = createRoot(document.createElement("div"));
    request.mockResolvedValueOnce(reply(1, original));
    await act(async () => { second.render(createElement(Probe, { pid: "P1" })); });
    await act(async () => { type("unsaved"); });
    const fresh = await read(2, { ...original, director: decision });
    expect(speech.put).not.toHaveBeenCalled();
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    request.mockResolvedValueOnce(reply(3, api!.project!));
    await act(async () => { second.unmount(); });
  });

  it("rejects a shared predecessor until its second owner unmounts", async () => {
    const first = api!;
    const second = createRoot(document.createElement("div"));
    request.mockResolvedValueOnce(reply(1, original));
    await act(async () => { second.render(createElement(Probe)); });
    const shared = await read(2, original);
    const other = api!;
    await act(async () => { first.install(shared); other.install(shared); });
    const fresh = await read(3, { ...original, director: decision });
    expect(acceptDirectorSnapshot("p1", shared, fresh)).toBe(false);
    await act(async () => { second.unmount(); });
    await act(async () => { expect(acceptDirectorSnapshot("p1", shared, fresh)).toBe(true); });
    expect(api!.project).toBe(fresh);
  });

  it.each(["peek", "tracksUpload", "setOwnRef", "put", "projectDictionary"] as const)(
    "blocks a director change during %s for a case variant of the book", async method => {
      const prior = api!.project!;
      const pending = deferred<Response>();
      request.mockReturnValueOnce(pending.promise);
      const file = new File(["test"], "test.wav");
      const operations = {
        peek: () => speechApi.peek("P1"),
        tracksUpload: () => speechApi.tracksUpload("P1", [file], null, "test", null),
        setOwnRef: () => speechApi.setOwnRef("P1", "a", file, false, false),
        put: () => speechApi.put("P1", prior, 1),
        projectDictionary: () => speechApi.projectDictionary("P1"),
      };
      const operation = operations[method]();
      const fresh = await read(2, { ...original, director: decision });
      expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
      pending.resolve(method === "projectDictionary"
        ? Response.json({ entries: [] }, { headers: { "x-project-rev": "3" } }) : reply(3, original));
      await operation;
      if (method === "projectDictionary") expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    },
  );

  it("does not use a newer dictionary revision as the project's base", async () => {
    const prior = api!.project!;
    const pending = deferred<Response>();
    request.mockReturnValueOnce(pending.promise);
    const reading = retainedGet("p1");
    request.mockResolvedValueOnce(Response.json({ entries: [] }, { headers: { "x-project-rev": "3" } }));
    await speechApi.projectDictionary("p1");
    pending.resolve(reply(2, { ...original, director: decision }));
    expect(acceptDirectorSnapshot("p1", prior, await reading)).toBe(false);
    expect(api!.project).toBe(prior);
    await write(1, () => type("two"), "two", original.director);
  });

  it("ignores object key order but preserves array order when checking director-only changes", async () => {
    const prior = api!.project!;
    const reordered = { ...original, director: { decisions: {}, annotations } };
    expect(acceptDirectorSnapshot("p1", prior, await read(2, reordered))).toBe(false);
    const settings = { ...original.settings };
    const { params, ...other } = settings;
    const updated = { ...original, settings: { ...other, params }, director: decision };
    const fresh = await read(2, updated);
    await act(async () => { expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(true); });
    expect(api!.project).toBe(fresh);
    const extra = { ...annotations[0], id: "second" };
    const pair = await read(3, { ...original, director: { ...decision, annotations: [...annotations, extra] } });
    await act(async () => { expect(acceptDirectorSnapshot("p1", fresh, pair)).toBe(true); });
    const reversed = await read(4, { ...original, director: { ...decision, annotations: [extra, ...annotations] } });
    await act(async () => { expect(acceptDirectorSnapshot("p1", pair, reversed)).toBe(true); });
  });

  it("accepts the signed result of a GET retained before mount", async () => {
    const prior = api!.project!;
    request.mockResolvedValueOnce(reply(2, { ...original, director: decision }));
    const fresh = await retainedGet("p1");
    await act(async () => { expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(true); });
    expect(api!.project).toBe(fresh);
  });

  it.each(["put", "replaceText"] as const)("protects against a direct %s including rejection and delayed acknowledgement", async method => {
    const prior = api!.project!;
    const send = () => method === "put" ? speechApi.put("p1", prior, 1) : speechApi.replaceText("p1", { text: "new" });
    const updated = { ...original, director: decision };
    const failed = deferred<Response>();
    request.mockReturnValueOnce(failed.promise);
    const failure = send();
    const duringFailure = await read(2, updated);
    expect(acceptDirectorSnapshot("p1", prior, duringFailure)).toBe(false);
    failed.reject(new Error("offline"));
    await expect(failure).rejects.toThrow();
    expect(acceptDirectorSnapshot("p1", prior, duringFailure)).toBe(false);
    const pending = deferred<Response>();
    request.mockReturnValueOnce(pending.promise);
    const writing = send();
    const duringWrite = await read(2, updated);
    expect(acceptDirectorSnapshot("p1", prior, duringWrite)).toBe(false);
    pending.resolve(reply(3, { ...original, name: "new" }));
    await writing;
    expect(acceptDirectorSnapshot("p1", prior, duringWrite)).toBe(false);
    expect(acceptDirectorSnapshot("p1", prior, await read(2, updated))).toBe(false);
    const installed = await read(3, { ...original, name: "new" });
    await act(async () => { api!.install(installed); });
    const next = await read(4, { ...updated, name: "new" });
    await act(async () => { expect(acceptDirectorSnapshot("p1", installed, next)).toBe(true); });
  });

  it.each([[2, "p1"], [3, "p1"], [3, "P1"]] as const)("checks delayed answers against own notice revision %i for %s without reloading", async (rev, pid) => {
    const prior = api!.project!;
    const pending = deferred<Response>();
    request.mockReturnValueOnce(pending.promise);
    const reading = retainedGet("p1");
    await act(async () => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
        detail: { changed: "project", pid, by: `window:${WINDOW_ID}`, rev },
      }));
    });
    expect(request).toHaveBeenCalledTimes(2);
    pending.resolve(reply(2, { ...original, director: decision }));
    const fresh = await reading;
    await act(async () => { expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(rev === 2); });
    expect(api!.project).toBe(rev === 2 ? fresh : prior);
  });

  it("drops the old session's notice revision when reconnecting", async () => {
    const prior = api!.project!;
    await act(async () => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
        detail: { changed: "project", pid: "p1", by: `window:${WINDOW_ID}`, rev: 99 },
      }));
      resetProjectRevisions();
      request.mockResolvedValueOnce(reply(1, original));
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "everything" } }));
    });
    const reopened = api!.project!;
    expect(reopened).not.toBe(prior);
    const fresh = await read(2, { ...original, director: decision });
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    await act(async () => { expect(acceptDirectorSnapshot("p1", reopened, fresh)).toBe(true); });
  });

  it("requires the installed predecessor to come from this book even at identical revisions", async () => {
    const foreign = await read(1, original, "p2");
    await act(async () => { api!.install(foreign); });
    expect(api!.project).toBe(foreign);
    const updated = { ...original, director: decision };
    expect(acceptDirectorSnapshot("p1", foreign, await read(2, updated))).toBe(false);
    const own = await read(2, original);
    await act(async () => { api!.install(own); });
    const fresh = await read(3, updated);
    await act(async () => { expect(acceptDirectorSnapshot("p1", own, fresh)).toBe(true); });
  });

  it("rejects circular and non-cloneable mutations without consuming either stack", async () => {
    await write(1, () => type("two"), "two", original.director);
    await write(2, () => type("three"), "three", original.director);
    await write(3, api!.undo, "two", original.director);
    const prior: SpeechProject & { director?: unknown } = api!.project!;
    const updated = { ...prior, director: decision };
    const fresh: SpeechProject & { director?: unknown } = await read(5, updated);
    const previous = prior.director;
    const current = fresh.director;
    prior.director = prior;
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    prior.director = previous;
    fresh.director = fresh;
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    fresh.director = new Proxy(decision, {});
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    fresh.director = current;
    expect(api!.project).toBe(prior);
    await act(async () => { expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(true); });
    await write(5, api!.redo, "three", decision);
    await write(6, api!.undo, "two", decision);
    await write(7, api!.undo, "one", decision);
  });

  it("rejects a signed GET edited in place to hide an unrelated change", async () => {
    const prior = api!.project!;
    const fresh = await read(2, { ...original, name: "other", director: decision });
    fresh.name = prior.name;
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    expect(api!.project).toBe(prior);
    expect(speech.put).not.toHaveBeenCalled();
  });

  it("preserves the mounted GET callable's configuration methods", async () => {
    const reloaded = await read(2, { ...original, name: "reload" });
    vi.mocked(speechApi.get).mockResolvedValueOnce(reloaded);
    await act(async () => { api!.reload(); });
    expect(speech.get).toHaveBeenCalledTimes(3);
    expect(api!.project).toBe(reloaded);
  });

  it("rejects a predecessor mutated to match another edit", async () => {
    const prior = api!.project!;
    const fresh = await read(2, { ...original, name: "other", director: decision });
    prior.name = fresh.name;
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    expect(api!.project).toBe(prior);
  });

  it("blocks adoption across a close and reopen until the old writer has settled", async () => {
    const saving = deferred<Response>();
    request.mockReturnValueOnce(saving.promise);
    await act(async () => { type("closing edit"); });
    await act(async () => { root.render(null); });
    expect(speech.put).toHaveBeenCalledTimes(1);
    request.mockResolvedValueOnce(reply(1, original));
    await render();
    const prior = api!.project!;
    const updated = { ...original, director: decision };
    const fresh = await read(2, updated);
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    expect(api!.project).toBe(prior);
    await act(async () => {
      saving.resolve(reply(3, speech.put.mock.calls[0][1]));
      await speech.put.mock.results[0].value;
    });
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    expect(acceptDirectorSnapshot("p1", prior, await read(2, updated))).toBe(false);
    expect(api!.project).toBe(prior);
  });

  it("keeps malformed annotations and verdicts out of both stacks", async () => {
    await write(1, () => type("two"), "two", original.director);
    await write(2, () => type("three"), "three", original.director);
    await write(3, api!.undo, "two", original.director);
    const prior = api!.project!;
    for (const director of [null, "invalid", { notes: [] }, { decisions: [] }, { decisions: { a: null } },
      { decisions: { a: { decision: "maybe" } } }, { decisions: { a: { decision: "fix", remark: 42 } } },
      { annotations: [annotations[0], annotations[0]] }, { annotations: [{ ...annotations[0], intent: { kind: "pause", pause_ms: 10001 } }] }]) {
      const body = { ...prior, director };
      request.mockResolvedValueOnce(Response.json(body, { headers: { "x-project-rev": "5" } }));
      expect(acceptDirectorSnapshot("p1", prior, await speechApi.get("p1"))).toBe(false);
      expect(api!.project).toBe(prior);
    }
    const valid = { ...prior, director: { annotations: [{ ...annotations[0], intent: { kind: "tempo", target_wpm: 120 } }], decisions: {} } } satisfies BookSnapshot;
    await act(async () => { expect(acceptDirectorSnapshot("p1", prior, await read(5, valid))).toBe(true); });
    await write(5, api!.redo, "three", valid.director);
    await write(6, api!.undo, "two", valid.director);
    await write(7, api!.undo, "one", valid.director);
  });

  it("does not deliver to a previous editor after switching books and reopening", async () => {
    const prior = api!.project!;
    for (const pid of ["p2", "p1"]) {
      request.mockResolvedValueOnce(reply(1, original));
      await act(async () => { root.render(createElement(Probe, { pid })); });
    }
    const fresh = await read(2, { ...original, director: decision });
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    expect(api!.project).not.toBe(prior);
    await act(async () => { expect(acceptDirectorSnapshot("p1", api!.project!, fresh)).toBe(true); });
  });

  it("leaves local typing and an in-flight save alone", async () => {
    const prior = api!.project!;
    const fresh = await read(2, { ...original, director: decision });
    await act(async () => { type("draft"); });
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    const saving = deferred<Response>();
    request.mockReturnValueOnce(saving.promise);
    let flush!: Promise<void>;
    await act(async () => { flush = api!.flush(); });
    expect(api!.saving).toBe(true);
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    expect(firstText(api!.project!)).toBe("draft");
    await act(async () => { saving.resolve(reply(3, api!.project!)); await flush; });
  });

  it("still clears history and waits for the reload on an external notice", async () => {
    await write(1, () => type("two"), "two", original.director);
    const prior = api!.project!;
    const fresh = await read(3, { ...prior, director: decision });
    const loading = deferred<Response>();
    request.mockReturnValueOnce(loading.promise);
    await act(async () => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p1", by: "agent" } }));
    });
    expect(api!.canUndo).toBe(false);
    expect(acceptDirectorSnapshot("p1", prior, fresh)).toBe(false);
    await act(async () => { loading.resolve(reply(4, { ...prior, name: "external" })); });
    expect(api!.project?.name).toBe("external");
  });
});

describe("saves of the window", () => {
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
    expect(firstTakeNumbers(api!.project!)).toEqual([1]);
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
    // this studio's reload fires the read rather than handing its promise back: act() above is what flushes it
    let reading!: void;
    await act(async () => { reading = api!.reload(); });
    await act(async () => { api!.edit((p) => ({ ...p, chapters: [{ id: "c", title: "", blocks: [block("a", "two", [take(1)])] }] })); });
    await act(async () => { answer.resolve(project([block("a", "one", [take(1)])])); await reading; });
    await tick();
    // The pre-edit answer does not replace the typing, and the pending save writes the typed text.
    expect(firstText(api!.project!)).toBe("two");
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
    await tick();
    expect(api!.error).toBeTruthy();
    // The kept copy holds the typing and the take the merge had just saved: the next attempt must not read the take
    // the server saved meanwhile as a local reversion and overwrite it.
    expect(firstText(api!.project!)).toBe("three");
    expect(firstTakeNumbers(api!.project!)).toEqual([1, 2]);
  });
});
