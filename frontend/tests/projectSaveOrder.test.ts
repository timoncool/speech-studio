import { act, createElement, useEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { resetProjectRevisions, WINDOW_ID } from "../src/lib/api";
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
const writes = () => request.mock.calls.filter(([url, init]) => init.method === "PUT" && !url.endsWith("/dictionary")).map(([url, init]) => {
  const project = JSON.parse(String(init.body)) as SpeechProject;
  const block = project.chapters[0].blocks[0];
  return {
    path: new URL(url, window.location.href).pathname, base: new Headers(init.headers).get("x-project-rev"),
    text: block.text, takes: block.takes.map(t => t.file), tracks: project.tracks?.map(t => t.id),
  };
});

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

let root: Root;
let editor: ReturnType<typeof useSpeechProject>;
const errors: string[] = [];
function Probe({ pid }: { pid: string }) {
  const value = useSpeechProject(pid);
  useEffect(() => {
    editor = value;
    if (value.error) errors.push(value.error);
  });
  return null;
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("fetch", request);
  request.mockReset();
  resetProjectRevisions();
  errors.length = 0;
  root = createRoot(document.createElement("div"));
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

async function open(pid = "p", rev = 0) {
  request.mockResolvedValueOnce(reply(rev, book(pid)));
  await act(async () => { root.render(createElement(Probe, { pid })); });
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

function beforeSubmit() {
  const submit = vi.fn();
  const failed = vi.fn();
  const done = editor.flushStrict().then(submit, failed);
  return { submit, failed, done };
}

it.each(["success", "failure"])("waits past stale A's failure for B's %s and submits only on success", async outcome => {
  await open();
  const a = pending();
  const b = pending();
  let action!: ReturnType<typeof beforeSubmit>;
  await act(async () => { type("A"); action = beforeSubmit(); });
  let soft!: Promise<void>;
  await act(async () => { type("B"); soft = editor.flush(); });
  expect(writes()).toMatchObject([{ text: "A", base: "0" }]);
  await act(async () => { a.reject(new Error("stale A")); });
  expect(writes()).toMatchObject([{ text: "A", base: "0" }, { text: "B", base: "0" }]);
  expect(errors).toEqual([]);
  expect(action.submit).not.toHaveBeenCalled();
  expect(action.failed).not.toHaveBeenCalled();
  await act(async () => {
    if (outcome === "success") b.resolve(reply(1, book("B")));
    else b.reject(new Error("terminal B"));
    await Promise.all([action.done, soft]);
    await vi.advanceTimersByTimeAsync(1000);
  });
  expect(writes()).toHaveLength(2);
  expect(editor.project?.chapters[0].blocks[0].text).toBe("B");
  if (outcome === "failure") {
    expect(action.failed).toHaveBeenCalledWith(new Error("terminal B"));
    expect(action.submit).not.toHaveBeenCalled();
    expect(editor.error).toBe("terminal B");
    request.mockResolvedValueOnce(reply(1, book("B")));
    await act(async () => { await editor.flushStrict(); });
    expect(writes()).toHaveLength(3);
    expect(editor.error).toBeNull();
  } else {
    expect(action.submit).toHaveBeenCalledOnce();
    expect(action.failed).not.toHaveBeenCalled();
  }
  await act(async () => { await editor.flushStrict(); });
  expect(writes()).toHaveLength(outcome === "success" ? 2 : 3);
});

it("drains a fresh timer during a PUT and never borrows a dictionary or another reader's base", async () => {
  await open();
  request.mockResolvedValueOnce(reply(0, { entries: [] })).mockResolvedValueOnce(reply(1, { entries: [] }))
    .mockResolvedValueOnce(reply(3, book("other")));
  await speechApi.projectDictionary("p");
  await speechApi.saveProjectDictionary("p", []);
  await speechApi.get("p");
  const a = pending();
  const b = pending();
  let action!: ReturnType<typeof beforeSubmit>;
  await act(async () => { type("A"); action = beforeSubmit(); });
  await act(async () => { type("B"); a.resolve(reply(4, book("A"))); });
  expect(writes()).toMatchObject([{ text: "A", base: "0" }, { text: "B", base: "4" }]);
  expect(action.submit).not.toHaveBeenCalled();
  await act(async () => { b.resolve(reply(5, book("B"))); await action.done; });
  expect(action.submit).toHaveBeenCalledOnce();
});

it("recovers A's 409 with queued B and the job, then waits for typing during the merged PUT", async () => {
  await open("p", 5);
  const a = pending();
  request.mockResolvedValueOnce(reply(7, book("p", true)));
  const merged = pending();
  const final = pending();
  let action!: ReturnType<typeof beforeSubmit>;
  await act(async () => { type("A"); action = beforeSubmit(); });
  await act(async () => { type("B"); void editor.flush(); a.resolve(conflict()); });
  expect(writes()).toMatchObject([
    { text: "A", base: "5" }, { text: "B", base: "7", takes: ["one.flac"], tracks: ["job"] },
  ]);
  await act(async () => { type("C"); await vi.advanceTimersByTimeAsync(500); });
  await act(async () => { merged.resolve(reply(8, book("B", true))); });
  expect(action.submit).not.toHaveBeenCalled();
  expect(action.failed).not.toHaveBeenCalled();
  expect(writes()).toHaveLength(3);
  expect(writes()[2]).toMatchObject({ text: "C", base: "8", takes: ["one.flac"], tracks: ["job"] });
  await act(async () => { final.resolve(reply(9, book("C", true))); await action.done; });
  expect(action.submit).toHaveBeenCalledOnce();
  expect(editor.canUndo).toBe(false);
  expect(request).toHaveBeenCalledTimes(5);
});

it("keeps a failed recovery for an explicit retry on a fresh base, not another queued PUT", async () => {
  await open();
  const a = pending();
  const read = pending();
  request.mockRejectedValueOnce(new Error("merge write failed"));
  let action!: ReturnType<typeof beforeSubmit>;
  await act(async () => { type("A"); action = beforeSubmit(); });
  await act(async () => { type("B"); void editor.flush(); a.resolve(conflict()); });
  await act(async () => { type("C"); read.resolve(reply(1, book("p", true))); await action.done; });
  expect(action.failed).toHaveBeenCalledWith(new Error("merge write failed"));
  expect(action.submit).not.toHaveBeenCalled();
  expect(editor.project?.chapters[0].blocks[0].text).toBe("C");
  await act(async () => { editor.reload(); await vi.advanceTimersByTimeAsync(1000); });
  expect(editor.error).toBe("merge write failed");
  expect(request).toHaveBeenCalledTimes(4);
  request.mockResolvedValueOnce(reply(2, book("p", true))).mockResolvedValueOnce(reply(3, book("C", true)));
  await act(async () => { await editor.flushStrict(); });
  expect(writes()).toMatchObject([
    { text: "A", base: "0" }, { text: "C", base: "1", takes: ["one.flac"] },
    { text: "C", base: "2", takes: ["one.flac"] },
  ]);
  expect(editor.error).toBeNull();
});

it("takes a slow PUT's own base for queued typing even after a different reader got ahead", async () => {
  await open("p", 7);
  const slow = reply(8, book("A"));
  const decoded = deferred<SpeechProject>();
  vi.spyOn(slow, "json").mockReturnValue(decoded.promise);
  request.mockResolvedValueOnce(slow).mockResolvedValueOnce(reply(10, book("other")))
    .mockResolvedValueOnce(conflict()).mockResolvedValueOnce(reply(10, book("A", true)))
    .mockResolvedValueOnce(reply(11, book("B", true)));
  let action!: ReturnType<typeof beforeSubmit>;
  await act(async () => { type("A"); action = beforeSubmit(); });
  await speechApi.get("p");
  await act(async () => { type("B"); decoded.resolve(book("A")); await action.done; });
  expect(writes()).toMatchObject([
    { text: "A", base: "7" }, { text: "B", base: "8" }, { text: "B", base: "10", tracks: ["job"] },
  ]);
  expect(action.submit).toHaveBeenCalledOnce();
});

it("reads before saving a dirty edit on this window's own job notice", async () => {
  await open();
  const job = pending();
  request.mockResolvedValueOnce(reply(3, book("A", true)));
  await act(async () => {
    type("A");
    notice({ changed: "project", pid: "p", job: true, by: `window:${WINDOW_ID}`, rev: 99 });
    await vi.advanceTimersByTimeAsync(500);
  });
  expect(writes()).toHaveLength(0);
  await act(async () => { job.resolve(reply(2, book("p", true))); });
  expect(writes()).toMatchObject([{ base: "2", text: "A", takes: ["one.flac"], tracks: ["job"] }]);
  expect(editor.canUndo).toBe(false);
  expect(request).toHaveBeenCalledTimes(3);
});

it("merges typing during reload and ignores an even later read error", async () => {
  await open();
  const old = pending();
  const current = pending();
  await act(async () => { editor.reload(); editor.reload(); type("A"); });
  await act(async () => { current.resolve(reply(4, book("p", true))); old.reject(new Error("old read")); });
  expect(editor.error).toBeNull();
  expect(editor.canUndo).toBe(false);
  request.mockResolvedValueOnce(reply(5, book("A", true)));
  await act(async () => { await editor.flushStrict(); });
  expect(writes()).toMatchObject([{ text: "A", base: "4", takes: ["one.flac"], tracks: ["job"] }]);
});

it("fences slow JSON on reconnect and sends the draft once against the new session's document", async () => {
  await open("p", 25);
  const slow = reply(26, book("old"));
  const decoded = deferred<SpeechProject>();
  vi.spyOn(slow, "json").mockReturnValue(decoded.promise);
  request.mockResolvedValueOnce(slow);
  await act(async () => { editor.reload(); });
  expect(slow.json).toHaveBeenCalledOnce();
  const fresh = pending();
  let action!: ReturnType<typeof beforeSubmit>;
  await act(async () => {
    type("draft");
    resetProjectRevisions();
    notice({ changed: "everything" });
    action = beforeSubmit();
  });
  expect(request).toHaveBeenCalledTimes(3);
  expect(writes()).toHaveLength(0);
  expect(new URL(request.mock.calls[2][0], window.location.href).pathname).toBe("/projects/p");
  request.mockResolvedValueOnce(reply(17, { entries: [] }));
  await speechApi.projectDictionary("p");
  await act(async () => { decoded.resolve(book("old")); });
  expect(editor.project?.chapters[0].blocks[0].text).toBe("draft");
  expect(writes()).toHaveLength(0);
  expect(action.submit).not.toHaveBeenCalled();
  request.mockResolvedValueOnce(reply(2, book("draft", true)));
  await act(async () => { fresh.resolve(reply(1, book("p", true))); await action.done; });
  expect(writes()).toMatchObject([{ base: "1", text: "draft", takes: ["one.flac"], tracks: ["job"] }]);
  expect(action.submit).toHaveBeenCalledOnce();
  expect(request).toHaveBeenCalledTimes(5);
});

it("isolates an in-flight save and its error when the pid changes", async () => {
  await open();
  const old = pending();
  await act(async () => { type("old"); void editor.flush(); });
  await open("other", 6);
  expect(editor.canUndo).toBe(false);
  expect(editor.saving).toBe(false);
  request.mockResolvedValueOnce(reply(7, book("new")));
  await act(async () => { type("new"); void editor.flush(); });
  expect(writes()).toMatchObject([{ path: "/projects/p", text: "old" }, { path: "/projects/other", text: "new", base: "6" }]);
  await act(async () => { old.reject(new Error("wrong pid")); });
  expect(editor.error).toBeNull();
  expect(editor.project?.chapters[0].blocks[0].text).toBe("new");
});

it("rechecks an invalidated PUT and a clean reconnect without reusing either old revision", async () => {
  await open("p", 20);
  const old = pending();
  let action!: ReturnType<typeof beforeSubmit>;
  await act(async () => { type("draft"); action = beforeSubmit(); });
  request.mockResolvedValueOnce(reply(0, book("p", true))).mockResolvedValueOnce(reply(1, book("draft", true)));
  await act(async () => {
    resetProjectRevisions();
    notice({ changed: "everything" });
    old.resolve(reply(21, book("old")));
    await action.done;
  });
  expect(action.submit).toHaveBeenCalledOnce();
  expect(writes()).toMatchObject([{ text: "draft", base: "20" }, { text: "draft", base: "0", tracks: ["job"] }]);
  request.mockResolvedValueOnce(reply(0, book("fresh")));
  await act(async () => { resetProjectRevisions(); notice({ changed: "everything" }); });
  expect(editor.project?.chapters[0].blocks[0].text).toBe("fresh");
  expect(request).toHaveBeenCalledTimes(5);
});

it("installs the text POST's own base and ignores a previous read and save", async () => {
  await open();
  const read = pending();
  await act(async () => { editor.reload(); });
  request.mockResolvedValueOnce(reply(2, book("replacement")));
  const fresh = await speechApi.replaceText("p", { text: "replacement" });
  await act(async () => { editor.install(fresh); read.resolve(reply(1, book("old"))); });
  expect(editor.project?.chapters[0].blocks[0].text).toBe("replacement");
  const old = pending();
  await act(async () => { type("A"); void editor.flush(); });
  request.mockResolvedValueOnce(reply(5, book("next")));
  const next = await speechApi.replaceText("p", { text: "next" });
  await act(async () => { editor.install(next); old.reject(new Error("previous save")); });
  expect(editor.error).toBeNull();
  expect(editor.canUndo).toBe(false);
  expect(editor.project?.chapters[0].blocks[0].text).toBe("next");
  request.mockResolvedValueOnce(reply(6, book("B")));
  await act(async () => { type("B"); await editor.flushStrict(); });
  expect(writes()).toMatchObject([{ text: "A", base: "2" }, { text: "B", base: "5" }]);
});

it("does not resurrect deleted text or undo steps after a stale acknowledgement and a fresh read", async () => {
  await open();
  const old = pending();
  await act(async () => { type("old"); void editor.flush(); });
  await act(async () => { type("queued"); void editor.flush(); notice({ changed: "project", pid: "p", deleted: true }); });
  await act(async () => { old.resolve(reply(1, book("old"))); });
  expect(editor.project).toBeNull();
  expect(editor.error).toBeTruthy();
  expect(editor.canUndo).toBe(false);
  expect(editor.canRedo).toBe(false);
  request.mockResolvedValueOnce(reply(3, book("restored"))).mockResolvedValueOnce(reply(4, book("new")));
  await act(async () => { notice({ changed: "project", pid: "p" }); });
  await act(async () => { type("new"); await editor.flushStrict(); });
  expect(writes()).toMatchObject([{ text: "old" }, { text: "new", base: "3" }]);
});
