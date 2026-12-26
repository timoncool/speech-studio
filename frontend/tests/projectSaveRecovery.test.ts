import { act, createElement, useEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { resetProjectRevisions } from "../src/lib/api";
import { emptyBlock } from "../src/lib/blockEdits";
import { PROJECT_CHANGED, type ChangeNotice } from "../src/lib/mcpBridge";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import { useSpeechProject } from "../src/lib/useSpeechProject";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function book(text: string, voiced = false): SpeechProject {
  const block = emptyBlock("b", "Ann", text);
  if (voiced) {
    block.active = 1;
    block.takes.push({
      n: 1, file: "one.flac", duration: 2, seed: 1, temperature: 1, key: "k", created: 0, source: "synth",
      synth_secs: 1, retried: [], qc: null, cost: null, estimate: null, text: "one", direction: "", fit_stretch: 1,
      fit_lead: 0, fit_over: false,
    });
  }
  return {
    kind: "speech", version: 1, name: "book", created: 0, cast: {}, dictionary: [],
    chapters: [{ id: "c", title: "", blocks: [block] }],
    tracks: voiced ? [{ id: "job", name: "job", muted: false, gain_db: 0, clips: [] }] : [],
    settings: {
      lang: "en", engine: "higgs", voice: null, pause_same_ms: 300, pause_switch_ms: 500, loudness: "video",
      params: { temperature: 1, top_k: 50, top_p: 1, seed_mode: "random", seed: 1, max_tokens: 0, steps: 8, speed: 1 },
      qc: { asr_check: false, strictness: "normal", takes: 1, similarity: false },
      auto_stress: false, normalize: true, normalize_off: [], timeline: false, max_stretch: 1,
      lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true,
      level_pieces: true, cloud_model: "", cloud_voice: "", cloud_values: {},
    },
  };
}

const request = vi.hoisted(() => {
  const transport = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
  vi.stubGlobal("fetch", transport.mockImplementation(async () => Response.json({})));
  return transport;
});
const reply = (rev: number, body: unknown) => Response.json(body, { headers: { "x-project-rev": String(rev) } });
const conflict = () => Response.json({ error: "project_changed" }, { status: 409 });
const writes = () => request.mock.calls.filter(([, init]) => init.method === "PUT").map(([, init]) => ({
  base: new Headers(init.headers).get("x-project-rev"), body: JSON.parse(String(init.body)) as SpeechProject,
}));

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function pending() {
  const response = deferred<Response>();
  request.mockReturnValueOnce(response.promise);
  return response;
}

let root: Root | null;
let editor: ReturnType<typeof useSpeechProject>;
function Probe({ pid }: { pid: string }) {
  const value = useSpeechProject(pid);
  useEffect(() => {
    editor = value;
  });
  return null;
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("fetch", request);
  request.mockReset();
  resetProjectRevisions();
  root = createRoot(document.createElement("div"));
});

afterEach(async () => {
  await act(async () => { root?.unmount(); });
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

async function open(pid = "p", rev = 0) {
  request.mockResolvedValueOnce(reply(rev, book(pid)));
  await act(async () => { root!.render(createElement(Probe, { pid })); });
  expect(editor.project?.chapters[0].blocks[0].text).toBe(pid);
}

function type(text: string) {
  editor.edit(p => {
    p.chapters[0].blocks[0].text = text;
    return p;
  });
}

function notice(detail: ChangeNotice) {
  window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail }));
}

const replace = () => editor.replace(() => speechApi.replaceText("p", { text: "new" }));
const methods = () => request.mock.calls.map(([, init]) => init.method ?? "GET");
const first = () => editor.project!.chapters[0].blocks[0];

function replacement() {
  const fresh = book("new");
  fresh.chapters[0].id = "new chapter";
  fresh.chapters[0].blocks[0].id = "new block";
  return fresh;
}

it("drains the writer, then applies only the in-flight voice assignment to the installed replacement", async () => {
  await open("p", 2);
  const initial = pending();
  const post = pending();
  let done!: Promise<SpeechProject>;
  await act(async () => { type("before"); done = replace(); });
  expect(methods()).toEqual(["GET", "PUT"]);
  await act(async () => { initial.resolve(reply(3, book("before"))); });
  expect(methods()).toEqual(["GET", "PUT", "POST"]);
  const assign = vi.fn((project: SpeechProject) => { project.cast.Ann = "voice"; return project; });
  await act(async () => {
    editor.edit(assign);
    await vi.advanceTimersByTimeAsync(1000);
    await editor.flush();
    editor.undo();
    post.resolve(reply(4, replacement()));
    await done;
  });
  expect(first().text).toBe("new");
  expect(editor.project?.cast.Ann).toBe("voice");
  expect(assign).toHaveBeenCalledOnce();
  expect(editor.canUndo).toBe(false);
  expect(writes()).toHaveLength(1);
  const saved = replacement();
  saved.cast.Ann = "voice";
  request.mockResolvedValueOnce(reply(5, saved));
  await act(async () => { editor.undo(); await editor.flushStrict(); });
  expect(writes()[1]).toMatchObject({ base: "4", body: { cast: { Ann: "voice" }, chapters: [{ blocks: [{ text: "new" }] }] } });
});

it("checks a timeout against the exact old revision and preserves typing for an intentional retry", async () => {
  await open("p", 3);
  const post = pending();
  const read = pending();
  let failure!: Promise<unknown>;
  await act(async () => { failure = expect(replace()).rejects.toThrow("timeout"); });
  await act(async () => { type("draft"); post.reject(new Error("timeout")); });
  expect(editor.conflict).toMatchObject({ kind: "unknownWrite", busy: true, canUseServer: false });
  await act(async () => { type("later"); read.resolve(reply(3, book("p"))); await failure; });
  expect(editor.conflict).toBeNull();
  expect(first().text).toBe("later");
  expect(methods()).toEqual(["GET", "POST", "GET"]);
  request.mockResolvedValueOnce(reply(4, book("later"))).mockResolvedValueOnce(reply(5, replacement()));
  await act(async () => { await replace(); });
  expect(first().text).toBe("new");
  expect(writes()[0]).toMatchObject({ base: "3", body: { chapters: [{ blocks: [{ text: "later" }] }] } });
  expect(methods()).toEqual(["GET", "POST", "GET", "PUT", "POST"]);
});

it.each(["timeout", "bad json", "http 503"])("fences the old book after commit (%s), including failed recovery and unmount", async mode => {
  await open("p", 8);
  const post = pending();
  request.mockRejectedValueOnce(new Error("read failed"));
  let failure!: Promise<unknown>;
  await act(async () => { failure = expect(replace()).rejects.toThrow("read failed"); });
  await act(async () => {
    type("draft");
    if (mode === "timeout") post.reject(new DOMException("timeout", "AbortError"));
    else post.resolve(mode === "bad json" ? new Response("{") : new Response("", { status: 503 }));
    await failure;
  });
  expect(editor.conflict).toMatchObject({ canKeepLocal: false, canUseServer: false, busy: false });
  await act(async () => {
    await expect(editor.resolveConflict("server")).rejects.toThrow();
    await expect(replace()).rejects.toThrow();
    await expect(editor.flushStrict()).rejects.toThrow();
    editor.undo(); editor.redo(); editor.reload();
    notice({ changed: "project", pid: "p", by: "agent", job: true });
    await vi.advanceTimersByTimeAsync(1000);
  });
  expect(first().text).toBe("draft");
  const read = pending();
  let retry!: Promise<void>;
  await act(async () => { retry = editor.resolveConflict("retry"); });
  await act(async () => { type("newest"); read.resolve(reply(9, replacement())); await retry; });
  expect(first().text).toBe("newest");
  expect(editor.conflict).toMatchObject({ kind: "unknownWrite", canUseServer: true });
  await act(async () => { await editor.flush(); root!.unmount(); root = null; await vi.advanceTimersByTimeAsync(1000); });
  expect(methods()).toEqual(["GET", "POST", "GET", "GET"]);
});

it("does not replay an indexed edit into a new chapter and rejects an outdated discard confirmation", async () => {
  await open();
  const post = pending();
  let failure!: Promise<unknown>;
  await act(async () => { failure = expect(replace()).rejects.toThrow(); });
  await act(async () => { type("old chapter draft"); post.resolve(reply(1, replacement())); await failure; });
  const staleChoice = editor.resolveConflict;
  expect(first().text).toBe("old chapter draft");
  await act(async () => { type("updated"); await expect(staleChoice("server")).rejects.toThrow(); });
  expect(first().text).toBe("updated");
  await act(async () => { await editor.resolveConflict("server"); editor.undo(); });
  expect(first().text).toBe("new");
  expect(editor.canUndo).toBe(false);
  expect(writes()).toHaveLength(0);
});

it("requires a new choice after a second 409 and retains independent audio at the chosen revision", async () => {
  await open("p", 6);
  const server = book("theirs");
  server.chapters[0].blocks.push({ ...book("other", true).chapters[0].blocks[0], id: "job" });
  request.mockResolvedValueOnce(conflict()).mockResolvedValueOnce(reply(7, server));
  await act(async () => { type("mine"); await expect(editor.flushStrict()).rejects.toThrow(); });
  expect(first().text).toBe("mine");
  expect(editor.conflict).toMatchObject({ kind: "merge", canKeepLocal: true });
  request.mockResolvedValueOnce(conflict()).mockResolvedValueOnce(reply(8, server));
  await act(async () => { await expect(editor.resolveConflict("local")).rejects.toThrow(); });
  expect(editor.conflict?.busy).toBe(false);
  expect(first().text).toBe("mine");
  expect(methods()).toEqual(["GET", "PUT", "GET", "PUT", "GET"]);
  const result = structuredClone(server);
  result.chapters[0].blocks[0].text = "mine";
  request.mockResolvedValueOnce(reply(9, result));
  await act(async () => { await editor.resolveConflict("local"); });
  expect(writes().map(write => write.base)).toEqual(["6", "7", "8"]);
  expect(writes()[2].body.chapters[0].blocks).toMatchObject([{ text: "mine" }, { takes: [{ file: "one.flac" }] }]);
  expect(editor.conflict).toBeNull();
  expect(editor.canUndo).toBe(false);
});

it("uses the same collision plan for a late GET, and invalid identities never authorize a PUT", async () => {
  await open();
  const read = pending();
  const server = book("other");
  server.chapters[0].blocks.push(emptyBlock("b", "Ann", "duplicate"));
  await act(async () => { editor.reload(); type("mine"); read.resolve(reply(1, server)); });
  expect(editor.conflict).toMatchObject({ kind: "merge", canKeepLocal: false });
  await act(async () => {
    await expect(editor.resolveConflict("local")).rejects.toThrow();
    await vi.advanceTimersByTimeAsync(1000);
  });
  expect(writes()).toHaveLength(0);
  expect(first().text).toBe("mine");
});

it("does not install a late recovery into another pid", async () => {
  await open();
  request.mockRejectedValueOnce(new Error("timeout"));
  const read = pending();
  let failure!: Promise<unknown>;
  await act(async () => { failure = expect(replace()).rejects.toThrow(); });
  await open("second", 7);
  await act(async () => { read.resolve(reply(2, replacement())); await failure; });
  expect(first().text).toBe("second");
  expect(editor.conflict).toBeNull();
  expect(writes()).toHaveLength(0);
});

it("keeps a definite validation rejection separate from an ambiguous write", async () => {
  await open();
  request.mockResolvedValueOnce(Response.json({ error: "invalid_request" }, { status: 400 }));
  await act(async () => { await expect(replace()).rejects.toThrow("invalid_request"); });
  expect(editor.conflict).toBeNull();
  expect(first().text).toBe("p");
  expect(methods()).toEqual(["GET", "POST"]);
});

it("invalidates a recovery GET on reconnect and saves only the latest voice against the new job's revision", async () => {
  await open("p", 20);
  request.mockRejectedValueOnce(new Error("timeout"));
  const old = pending();
  let failure!: Promise<unknown>;
  await act(async () => { failure = expect(replace()).rejects.toThrow(); });
  await act(async () => {
    resetProjectRevisions();
    notice({ changed: "everything" });
    editor.edit(p => { p.cast.Ann = "voice"; return p; });
    old.resolve(reply(21, book("p")));
    await failure;
  });
  expect(editor.conflict?.canUseServer).toBe(false);
  expect(editor.project?.cast.Ann).toBe("voice");
  expect(writes()).toHaveLength(0);
  request.mockResolvedValueOnce(reply(1, book("new", true)));
  await act(async () => { await editor.resolveConflict("retry"); });
  expect(writes()).toHaveLength(0);
  const put = pending();
  let saving!: Promise<void>;
  await act(async () => { saving = editor.resolveConflict("local"); });
  expect(writes()[0]).toMatchObject({
    base: "1", body: { cast: { Ann: "voice" }, chapters: [{ blocks: [{ text: "new", takes: [{ file: "one.flac" }] }] }] },
  });
  const saved = book("new", true);
  saved.cast.Ann = "voice";
  const final = structuredClone(saved);
  final.cast.Ann = "later";
  request.mockResolvedValueOnce(reply(3, final));
  await act(async () => {
    editor.edit(p => { p.cast.Ann = "later"; return p; });
    put.resolve(reply(2, saved));
    await saving;
  });
  expect(writes()[1]).toMatchObject({ base: "2", body: { cast: { Ann: "later" } } });
  expect(editor.project?.cast.Ann).toBe("later");
  expect(first().takes[0].file).toBe("one.flac");
  expect(methods()).toEqual(["GET", "POST", "GET", "GET", "PUT", "PUT"]);
});

it("withdraws both choices if the server cannot be checked after a rejected write", async () => {
  await open();
  request.mockResolvedValueOnce(conflict()).mockRejectedValueOnce(new Error("offline"));
  await act(async () => { type("mine"); await expect(editor.flushStrict()).rejects.toThrow("offline"); });
  expect(editor.conflict).toMatchObject({ canKeepLocal: false, canUseServer: false });
  expect(first().text).toBe("mine");
  request.mockResolvedValueOnce(reply(1, book("other")));
  await act(async () => { await editor.resolveConflict("retry"); });
  expect(methods()).toEqual(["GET", "PUT", "GET", "GET"]);
  await act(async () => { await editor.resolveConflict("server"); });
  expect(first().text).toBe("other");
  expect(writes()).toHaveLength(1);
});
