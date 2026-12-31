import "./support/initialLanguage";
import { act, createElement, useEffect, type ComponentType } from "react";
import i18n from "../src/lib/i18n";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, JobCancelledError, resetProjectRevisions } from "../src/lib/api";
import * as following from "../src/lib/followJob";
import { PROJECT_CHANGED, type ChangeNotice } from "../src/lib/mcpBridge";
import { type ListenProject, VAD_DEFAULTS } from "../src/lib/listen";
import { useListenProject } from "../src/lib/useSpeechProject";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function recording(text: string, generation = 0): ListenProject {
  return {
    kind: "listening", version: 1, created: 1, name: "test", duration: 1, origin: "", source: "a.wav",
    settings: { engine: "", lang: "auto", cloud_model: "", speakers: 0, separate: false, filter: false,
      prompt: "", denoise: false, denoise_db: 18, vad: VAD_DEFAULTS },
    speakers: { "0": text }, reference: "", fixes: [],
    made: { at: 1, by: "test", lang: "en", separated: false, hidden: 0 },
    ...(generation ? { recognition_generation: generation } : {}),
    lines: [{ id: "l0", text, speaker: "0", start: 0, end: 1, hidden: false, approx: false,
      evidence: null, flag: null, words: [{ text, cut: false, start: 0, end: 1 }] }],
  };
}

const request = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
const reply = (rev: number, body: unknown) => Response.json(body, { headers: { "x-project-rev": String(rev) } });
const conflict = () => Response.json({ error: "project_changed" }, { status: 409 });
const writes = () => request.mock.calls.filter(([, init]) => init.method === "PUT").map(([, init]) => ({
  base: new Headers(init.headers).get("x-project-rev"), body: JSON.parse(String(init.body)) as ListenProject,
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
let editor: ReturnType<typeof useListenProject>;
function Probe({ pid }: { pid: string }) {
  const value = useListenProject(pid);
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


async function open(pid = "p") {
  request.mockResolvedValueOnce(reply(0, recording(pid)));
  await act(async () => { root!.render(createElement(Probe, { pid })); });
  expect(editor.project?.lines[0].text).toBe(pid);
}

function notice(detail: ChangeNotice) {
  window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail }));
}


it("holds a draft edited during a late job read even with identical time and line ids", async () => {
  await open();
  const job = pending();
  await act(async () => { notice({ changed: "project", pid: "p", job: true }); });
  await act(async () => {
    editor.edit(p => { p.lines[0].words[0].cut = true; return p; });
    job.resolve(reply(1, recording("new", 1)));
    await vi.advanceTimersByTimeAsync(600);
  });
  expect(writes()).toEqual([]);
  expect(editor.conflict?.kind).toBe("recognitionChanged");
  expect(editor.project?.lines[0].words[0]).toMatchObject({ text: "p", cut: true });
  await act(async () => editor.resolveConflict("server"));
  expect(editor.project).toEqual(recording("new", 1));
  expect(editor.canUndo).toBe(false);
});

it("requires a decision on a clean external change but accepts an exact clean job", async () => {
  await open();
  editor.trackJob()("mine");
  request.mockResolvedValueOnce(reply(1, recording("own", 1)));
  await act(async () => notice({ changed: "project", pid: "p", job: true, job_id: "mine", rev: 1 }));
  expect(editor.project).toEqual(recording("own", 1));
  request.mockResolvedValueOnce(reply(2, recording("remote", 2)));
  await act(async () => notice({ changed: "project", pid: "p", job: true, job_id: "other", rev: 2 }));
  expect(editor.project).toEqual(recording("own", 1));
  expect(editor.conflict?.kind).toBe("recognitionChanged");
  expect(writes()).toHaveLength(0);
});

it("rechecks after a pending write and a second collision without mixing transcripts", async () => {
  await open();
  const save = pending();
  const draft = recording("p");
  draft.lines[0].words[0].cut = true;
  await act(async () => {
    editor.edit(() => draft);
    void editor.flush();
    await Promise.resolve();
  });
  const remote = { ...recording("other", 1), duration: 9 };
  request.mockResolvedValueOnce(reply(2, remote));
  await act(async () => {
    notice({ changed: "project", pid: "p", job: true });
    save.resolve(reply(1, draft));
  });
  expect(editor.conflict?.kind).toBe("recognitionChanged");
  request.mockResolvedValueOnce(conflict()).mockResolvedValueOnce(reply(3, recording("third", 2)));
  await act(async () => { await expect(editor.resolveConflict("local")).rejects.toThrow(); });
  expect(writes()).toEqual([{ base: "0", body: draft }, { base: "2", body: {
    ...remote, lines: draft.lines, speakers: draft.speakers,
  } }]);
  expect(editor.project).toEqual(draft);
  request.mockRejectedValueOnce(new Error("offline"));
  await act(async () => { await expect(editor.resolveConflict("retry")).rejects.toThrow("offline"); });
  expect(editor.conflict?.canUseServer).toBe(false);
  request.mockResolvedValueOnce(reply(4, recording("third", 2)));
  await act(async () => editor.resolveConflict("retry"));
  const chosen = { ...draft, recognition_generation: 2 };
  request.mockResolvedValueOnce(reply(5, chosen));
  await act(async () => editor.resolveConflict("local"));
  expect(writes().at(-1)).toEqual({ base: "4", body: chosen });
  expect(editor.project).toEqual(chosen);
  expect(editor.canUndo).toBe(false);
});

it("prevents old callbacks and local overwrite when a different source reuses an id", async () => {
  await open();
  const previous = editor.edit;
  const other = { ...recording("other", 1), source: "b.wav" };
  request.mockResolvedValueOnce(reply(1, other));
  await act(async () => editor.reload());
  expect(editor.conflict).toMatchObject({ kind: "recognitionChanged", canKeepLocal: false });
  await act(async () => { await expect(editor.resolveConflict("local")).rejects.toThrow(); });
  await act(async () => editor.resolveConflict("server"));
  await act(async () => {
    previous(() => recording("wrong"));
    await vi.advanceTimersByTimeAsync(600);
  });
  expect(editor.project).toEqual(other);
  expect(writes()).toHaveLength(0);
});

it("rebases independent edits after reconnect and refuses competing names", async () => {
  await open();
  const remote = recording("p");
  remote.lines[0].hidden = true;
  remote.speakers["0"] = "new";
  const merged = structuredClone(remote);
  merged.lines[0].words[0].cut = true;
  request.mockResolvedValueOnce(reply(6, remote)).mockResolvedValueOnce(reply(7, merged));
  await act(async () => {
    editor.edit(p => { p.lines[0].words[0].cut = true; return p; });
    resetProjectRevisions();
    notice({ changed: "everything" });
  });
  expect(writes()).toEqual([{ base: "6", body: merged }]);
  request.mockResolvedValueOnce(conflict()).mockResolvedValueOnce(reply(8, { ...merged, name: "remote" }));
  await act(async () => {
    editor.edit(p => ({ ...p, name: "local" }));
    await editor.flush();
  });
  expect(editor.conflict?.kind).toBe("merge");
  expect(editor.project?.name).toBe("local");
});

it("undo saves a legacy draft at its acknowledged revision and ignores a late read after switching", async () => {
  await open();
  request.mockResolvedValueOnce(reply(1, { ...recording("p"), name: "changed" }))
    .mockResolvedValueOnce(reply(2, recording("p")));
  await act(async () => {
    editor.edit(p => ({ ...p, name: "changed" }));
    await editor.flushStrict();
  });
  await act(async () => editor.undo());
  expect(writes()[1]).toEqual({ base: "1", body: recording("p") });
  const late = pending();
  await act(async () => editor.reload());
  await open("q");
  await act(async () => late.resolve(reply(3, recording("late", 1))));
  expect(editor.project).toEqual(recording("q"));
  expect(editor.conflict).toBeNull();
});

it("stops the active transcription and waits for cancellation without replacing the transcript", async () => {
  vi.stubGlobal("__APP_VERSION__", "0.3.5");
  const { default: ListenEditor } = await import("../src/components/listening/ListenEditor");
  const container = document.createElement("div");
  await act(async () => { root?.unmount(); });
  root = createRoot(container);
  const done = deferred<unknown>();
  vi.spyOn(following, "followJob").mockReturnValueOnce(done.promise);
  const stop = vi.spyOn(api, "cancelJob").mockResolvedValue({ id: "asr1", status: "cancelling" });
  request.mockResolvedValueOnce(reply(1, recording("original"))).mockResolvedValueOnce(Response.json({ job_id: "asr1" }));
  await act(async () => root!.render(createElement(ListenEditor, { pid: "p", onBack: vi.fn(), onOpen: vi.fn() })));
  const button = (label: string) => Array.from(container.querySelectorAll("button")).find(b => b.textContent === label)!;
  await act(async () => button(i18n.t("listen.retranscribe")).click());
  await act(async () => button(i18n.t("uxtranscript.replace")).click());
  await act(async () => button(i18n.t("voices.asrCancel")).click());
  expect(stop).toHaveBeenCalledWith("asr1");
  expect(button(i18n.t("jobs.cancelling")).disabled).toBe(true);
  await act(async () => done.reject(new JobCancelledError()));
  expect(button(i18n.t("listen.retranscribe")).disabled).toBe(false);
  expect(container.textContent).toContain("original");
  expect(request).toHaveBeenCalledTimes(2);
});

it("keeps the editor open and blocks dependent actions when a draft cannot save", async () => {
  vi.stubGlobal("__APP_VERSION__", "0.3.5");
  const { default: ListenEditor } = await vi.importActual<{
    default: ComponentType<{ pid: string; onBack: () => void; onOpen: (pid: string) => void }>;
  }>("../src/components/listening/ListenEditor");
  const container = document.createElement("div");
  await act(async () => { root?.unmount(); });
  root = createRoot(container);
  const leave = vi.fn();
  const project = recording("p");
  project.lines[0].words[0].cut = true;
  request.mockResolvedValueOnce(reply(0, project)).mockRejectedValue(new Error("offline"));
  await act(async () => { root!.render(createElement(ListenEditor, { pid: "p", onBack: leave, onOpen: leave })); });
  const input = container.querySelector("input")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "draft");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const button = (label: string) => Array.from(container.querySelectorAll("button"))
    .find(b => b.textContent === label || b.getAttribute("aria-label") === label)!;
  const toggleMenu = () => act(async () => button(i18n.t("nav.editorMore")).click());
  for (const key of ["listen.retranscribe", "listen.toSpeech", "listen.applyCut", "listen.back"] as const) {
    if (key === "listen.toSpeech") await toggleMenu();
    expect(button(i18n.t(key)).disabled).toBe(false);
    await act(async () => button(i18n.t(key)).click());
    if (key === "listen.retranscribe") await act(async () => button(i18n.t("uxtranscript.replace")).click());
    if (key === "listen.toSpeech") await toggleMenu();
    expect(button(i18n.t(key)).disabled).toBe(false);
    if (key === "listen.toSpeech") await toggleMenu();
  }
  expect(leave).not.toHaveBeenCalled();
  expect(writes().map(write => write.body.name)).toEqual(["draft", "draft", "draft", "draft"]);
  expect(request.mock.calls.every(([url]) => url.endsWith("/listen/p"))).toBe(true);
});
