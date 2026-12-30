import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
  api, ApiError, apiFetch, coded, dictionarySnapshotRev, getCoded, isObsoleteSnapshot, postCoded, projectRev,
  resetProjectRevisions, sendCoded, snapshotRev, WINDOW_ID,
} from "../src/lib/api";
import { PROJECT_CHANGED, startBridge } from "../src/lib/mcpBridge";
import { speechApi, type SpeechProject } from "../src/lib/speech";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));

const request = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
const revision = "x-project-rev";
const speechProject: SpeechProject = {
  kind: "speech", version: 1, name: "Book", created: 1, cast: {}, dictionary: [],
  settings: {
    lang: "ru", engine: "higgs", voice: null,
    params: { temperature: 1, top_k: 50, top_p: 1, seed_mode: "fixed", seed: 1, max_tokens: 1024, steps: 10, speed: 1 },
    pause_same_ms: 200, pause_switch_ms: 400, loudness: "off",
    qc: { asr_check: false, strictness: "normal", takes: 1, similarity: false },
    auto_stress: false, normalize: false, normalize_off: [], timeline: false, max_stretch: 1,
    lead_into_silence: false, room_tone: false, breaths: false, continuation: false,
    tidy_pauses: false, level_pieces: false, cloud_model: "", cloud_voice: "", cloud_values: {},
  },
  chapters: [{ id: "c1", title: "Chapter", blocks: [{
    id: "b1", speaker: "Narrator", voice: null, text: "Текст", direction: "", pause_ms: null,
    hidden: false, takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null,
  }] }],
};
const reply = (rev: number | string, body: unknown = speechProject) =>
  Response.json(body, { headers: { [revision]: String(rev) } });
const lastHeaders = () => new Headers(request.mock.calls.at(-1)![1].headers);

function pendingResponse() {
  let finish!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise<Response>(resolve => { finish = resolve; }));
  return finish;
}

beforeEach(() => {
  resetProjectRevisions();
  request.mockReset();
  vi.stubGlobal("fetch", request);
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("orders reads separately per project and dictionary even when the first request returns a higher number last", async () => {
  const firstA = pendingResponse();
  const firstB = pendingResponse();
  const firstDict = pendingResponse();
  const a = speechApi.get("A");
  const b = speechApi.get("B");
  const dictionary = speechApi.projectDictionary("A");
  request.mockResolvedValueOnce(reply(5)).mockResolvedValueOnce(reply(0)).mockResolvedValueOnce(reply(8, { entries: [] }));
  const latestA = await speechApi.get("A");
  const latestB = await speechApi.get("B");
  const latestDict = await speechApi.projectDictionary("A");
  firstA(reply(9));
  firstB(reply(0));
  firstDict(reply(4, { entries: [] }));
  const late = await Promise.all([a, b, dictionary]);
  expect(projectRev("A")).toBe(5);
  expect(projectRev("B")).toBe(0);
  expect(late.map(snapshotRev)).toEqual([9, 0, 4]);
  expect(late.map(isObsoleteSnapshot)).toEqual([true, true, true]);
  expect([latestA, latestB, latestDict].map(isObsoleteSnapshot)).toEqual([false, false, false]);
  expect(Reflect.ownKeys(latestA)).toEqual(Reflect.ownKeys(speechProject));
  expect(snapshotRev({ ...latestA })).toBeUndefined();
  expect(isObsoleteSnapshot({})).toBe(false);
  expect(snapshotRev(null)).toBeUndefined();
  request.mockResolvedValueOnce(reply(6)).mockResolvedValueOnce(reply(1)).mockResolvedValueOnce(reply(10, { entries: [] }));
  await speechApi.put("A", latestA);
  expect(lastHeaders().get(revision)).toBe("5");
  await speechApi.put("B", latestB);
  expect(lastHeaders().get(revision)).toBe("0");
  await speechApi.saveProjectDictionary("A", []);
  expect(lastHeaders().get(revision)).toBe("8");
  expect(projectRev("A")).toBe(6);
});

it("publishes only after JSON decoding and keeps the slow body's own revision", async () => {
  const response = reply(3);
  let finish!: (value: unknown) => void;
  vi.spyOn(response, "json").mockReturnValue(new Promise(resolve => { finish = resolve; }));
  request.mockResolvedValueOnce(response).mockResolvedValueOnce(reply(4));
  const headersOnly = await apiFetch("/projects/slow");
  expect(projectRev("slow")).toBeUndefined();
  const slow = coded(headersOnly);
  const current = await speechApi.get("slow");
  finish(structuredClone(speechProject));
  const late = await slow;
  expect(snapshotRev(late)).toBe(3);
  expect(isObsoleteSnapshot(late)).toBe(true);
  expect(snapshotRev(current)).toBe(4);
  expect(projectRev("slow")).toBe(4);
});

it("keeps a concurrent PUT's explicit base and answer apart from a newer read and the following PUT", async () => {
  request.mockResolvedValueOnce(reply(7));
  const original = await speechApi.get("writes");
  const finish = pendingResponse();
  const saving = speechApi.put("writes", original, 5);
  expect(request).toHaveBeenCalledTimes(2);
  const [url, init] = request.mock.calls[1];
  expect(new URL(url, window.location.href).pathname).toBe("/projects/writes");
  expect(init.method).toBe("PUT");
  expect(JSON.parse(String(init.body))).toStrictEqual(Object.fromEntries(Object.entries(original).filter(([key]) => key !== "dictionary")));
  expect(lastHeaders().get(revision)).toBe("5");
  request.mockResolvedValueOnce(reply(10));
  const newer = await speechApi.get("writes");
  finish(reply(8));
  const saved = await saving;
  expect(projectRev("writes")).toBe(10);
  expect(snapshotRev(original)).toBe(7);
  expect(snapshotRev(saved)).toBe(8);
  expect(isObsoleteSnapshot(saved)).toBe(true);
  request.mockResolvedValueOnce(reply(11));
  await speechApi.put("writes", newer);
  expect(lastHeaders().get(revision)).toBe("10");
  expect(lastHeaders().get("x-speech-window")).toBe(WINDOW_ID);
  expect(projectRev("writes")).toBe(11);
});

it.each(["success", "conflict"])("restores own_ref only against the first PUT revision: %s", async outcome => {
  const reference = { file: "clip.wav", text: "Пример", whole: false };
  const draft = structuredClone(speechProject);
  draft.chapters[0].blocks[0].own_ref = reference;
  const created = { ...speechProject, name: "Created" };
  const restored = { ...draft, name: created.name };
  const finish = pendingResponse();
  const saving = speechApi.put("refs", draft, 5);
  expect(lastHeaders().get(revision)).toBe("5");
  if (outcome === "conflict") {
    request.mockResolvedValueOnce(reply(10))
      .mockResolvedValueOnce(Response.json({ error: "project_changed" }, { status: 409 }));
    await speechApi.get("refs");
    finish(reply(6, created));
    await expect(saving).rejects.toMatchObject({ code: "project_changed" });
    expect(request).toHaveBeenCalledTimes(3);
    expect(projectRev("refs")).toBe(10);
  } else {
    request.mockResolvedValueOnce(reply(7, restored));
    finish(reply(6, created));
    const saved = await saving;
    expect(request).toHaveBeenCalledTimes(2);
    expect(saved.chapters[0].blocks[0].own_ref).toEqual(reference);
    expect(snapshotRev(saved)).toBe(7);
    expect(projectRev("refs")).toBe(7);
  }
  const [url, init] = request.mock.calls.at(-1)!;
  expect(new URL(url, window.location.href).pathname).toBe("/projects/refs");
  expect(init.method).toBe("PUT");
  expect(lastHeaders().get(revision)).toBe("6");
  expect(JSON.parse(String(init.body))).toStrictEqual(Object.fromEntries(Object.entries(restored).filter(([key]) => key !== "dictionary")));
});

it("shares a confirmed save only with the other copy at the save's actual base", async () => {
  const dict = { entries: [] };
  request.mockResolvedValueOnce(reply(1)).mockResolvedValueOnce(reply(1, dict))
    .mockResolvedValueOnce(reply(2, dict)).mockResolvedValueOnce(reply(3))
    .mockResolvedValueOnce(reply(4, dict)).mockResolvedValueOnce(reply(5)).mockResolvedValueOnce(reply(6, dict));
  const project = await speechApi.get("shared");
  await speechApi.projectDictionary("shared");
  await speechApi.saveProjectDictionary("shared", []);
  expect(projectRev("shared")).toBe(2);
  expect(snapshotRev(project)).toBe(1);
  await speechApi.put("shared", project);
  expect(lastHeaders().get(revision)).toBe("2");
  await speechApi.saveProjectDictionary("shared", []);
  expect(lastHeaders().get(revision)).toBe("3");
  await sendCoded("PUT", "/projects/shared?rev=1", project);
  expect(lastHeaders().has(revision)).toBe(false);
  await speechApi.saveProjectDictionary("shared", []);
  expect(lastHeaders().get(revision)).toBe("4");
  expect(projectRev("shared")).toBe(5);
});

it("ignores peek, partial dictionaries, unrelated routes and mutations but tracks replacement text", async () => {
  request.mockResolvedValueOnce(reply(10)).mockResolvedValueOnce(reply(11, { entries: [] }));
  await speechApi.get("routes");
  const local = await speechApi.projectDictionary("routes");
  request.mockImplementation(async () => reply(99));
  const peek = await speechApi.peek("routes");
  expect(lastHeaders().get("x-speech-window")).toBe(WINDOW_ID);
  await getCoded("/projects/routes/dictionary?from=2");
  await getCoded("/projects/routes/dictionary/try");
  await getCoded("/projects/routes/text");
  await postCoded("/projects/routes", speechProject);
  const wrongDocument = speechApi.dictionary();
  await expect(wrongDocument).rejects.toBeInstanceOf(ApiError);
  await expect(wrongDocument).rejects.toMatchObject({ code: "invalid_response" });
  const token = "a".repeat(64);
  request.mockResolvedValueOnce(Response.json({ entries: [] }, { headers: { "x-dictionary-rev": token } }));
  expect(dictionarySnapshotRev(await speechApi.dictionary())).toBe(token);
  expect(projectRev("routes")).toBe(10);
  expect(dictionarySnapshotRev(local)).toBe(11);
  expect(isObsoleteSnapshot(local)).toBe(false);
  await speechApi.queue("routes");
  expect(lastHeaders().get("x-hub-skip")).toBe("1");
  expect(projectRev("routes")).toBe(10);
  expect(snapshotRev(peek)).toBeUndefined();
  request.mockResolvedValueOnce(reply(12, { entries: [], more: true, next: 1, total: 2 }))
    .mockResolvedValueOnce(reply(13)).mockResolvedValueOnce(reply(14, { entries: [] })).mockResolvedValueOnce(reply(15));
  await speechApi.projectDictionary("routes");
  const replacement = await speechApi.replaceText("routes", { text: "new" });
  expect(snapshotRev(replacement)).toBe(13);
  await speechApi.saveProjectDictionary("routes", []);
  expect(lastHeaders().get(revision)).toBe("11");
  await speechApi.put("routes", replacement);
  expect(lastHeaders().get(revision)).toBe("13");
});

it("accepts only server project ids and safe decimal revisions", async () => {
  const pid = "a1".repeat(20);
  request.mockImplementation(async () => reply(Number.MAX_SAFE_INTEGER));
  for (const invalid of [pid + "b", "bad-id", "a_b", "я"]) {
    await speechApi.get(invalid);
    expect(projectRev(invalid)).toBeUndefined();
  }
  const project = await speechApi.get(pid);
  expect(snapshotRev(project)).toBe(Number.MAX_SAFE_INTEGER);
  for (const invalid of ["", "+1", "-1", "1.5", "1e3", "NaN", "Infinity", "1, 2", "9007199254740992"]) {
    request.mockResolvedValueOnce(reply(invalid));
    await expect(speechApi.get(pid)).rejects.toMatchObject({ code: "invalid_revision" });
    expect(projectRev(pid)).toBe(Number.MAX_SAFE_INTEGER);
  }
  request.mockResolvedValueOnce(Response.json(speechProject));
  await expect(speechApi.get(pid)).rejects.toMatchObject({ code: "invalid_revision" });
  await speechApi.put(pid, project);
  expect(lastHeaders().get(revision)).toBe(String(Number.MAX_SAFE_INTEGER));
});

it("keeps the non-Speech project decoder and queued edits working", async () => {
  request.mockResolvedValueOnce(Response.json({ mode: "dub" }))
    .mockResolvedValueOnce(reply(2, { mode: "dub" })).mockResolvedValueOnce(reply(3, { mode: "dub" }));
  const initial = await api.getProject("dub");
  expect(snapshotRev(initial)).toBeUndefined();
  const edit = await api.patch("dub", { mode: "dub" });
  expect(snapshotRev(edit)).toBe(2);
  await api.putProject("dub", edit);
  expect(lastHeaders().get(revision)).toBe("2");
  expect(projectRev("dub")).toBe(3);
});

it("does not advance either copy on broken JSON, offline, invalid input or conflict", async () => {
  request.mockResolvedValueOnce(reply(2)).mockResolvedValueOnce(reply(2, { entries: [] }))
    .mockResolvedValueOnce(new Response("{", { headers: { [revision]: "7" } }))
    .mockRejectedValueOnce(new TypeError("offline"))
    .mockResolvedValueOnce(Response.json({ error: "invalid_revision" }, { status: 400 }))
    .mockResolvedValueOnce(Response.json({ error: "project_changed" }, { status: 409, headers: { [revision]: "8" } }));
  const project = await speechApi.get("errors");
  await speechApi.projectDictionary("errors");
  await expect(speechApi.saveProjectDictionary("errors", [])).rejects.toThrow();
  await expect(speechApi.get("errors")).rejects.toThrow("offline");
  await expect(speechApi.put("errors", project, -1)).rejects.toMatchObject({ code: "invalid_revision" });
  expect(lastHeaders().get(revision)).toBe("-1");
  await expect(speechApi.put("errors", project)).rejects.toMatchObject({ code: "project_changed" });
  expect(lastHeaders().get(revision)).toBe("2");
  expect(projectRev("errors")).toBe(2);
  request.mockResolvedValueOnce(reply(3, { entries: [] }));
  await speechApi.saveProjectDictionary("errors", []);
  expect(lastHeaders().get(revision)).toBe("2");
});

it("keeps the voice catalogue's pinned string independent of project revisions", async () => {
  const pinned = "aBcD0123Ef".repeat(4);
  request.mockResolvedValueOnce(reply(3)).mockResolvedValueOnce(reply(88, { revision: pinned, voices: [] }))
    .mockResolvedValueOnce(reply(89, { revision: "F".repeat(40), voices: [] })).mockResolvedValueOnce(reply(90, { ok: true }));
  await speechApi.get("voices");
  const catalog = await api.voicesCatalog();
  await api.voicesCatalog();
  await api.voicesGet("A", catalog.revision);
  expect(JSON.parse(String(request.mock.calls.at(-1)![1].body))).toEqual({ name: "A", revision: pinned });
  expect(lastHeaders().has(revision)).toBe(false);
  expect(projectRev("voices")).toBe(3);
  expect(snapshotRev(catalog)).toBeUndefined();
});

it("resets both copies before everything once per confirmed reconnect and fences in-flight reads", async () => {
  vi.useFakeTimers();
  vi.spyOn(document, "hasFocus").mockReturnValue(false);
  class Stream {
    static current: Stream;
    constructor() { Stream.current = this; }
    close = vi.fn();
    onerror!: () => void;
    onmessage!: (message: { data: string }) => Promise<void>;
    send(data: unknown) { return this.onmessage({ data: JSON.stringify(data) }); }
  }
  vi.stubGlobal("EventSource", Stream);
  const originalError = console.error;
  const originalWarn = console.warn;
  const seen: Array<number | undefined> = [];
  const observe = () => seen.push(projectRev("session"));
  window.addEventListener(PROJECT_CHANGED, observe);
  try {
    request.mockResolvedValueOnce(reply(20)).mockResolvedValueOnce(reply(20, { entries: [] }));
    const original = await speechApi.get("session");
    await speechApi.projectDictionary("session");
    const finish = pendingResponse();
    const pending = speechApi.get("session");
    startBridge();
    await Stream.current.send({ window: 1 });
    Stream.current.onerror();
    vi.advanceTimersByTime(2000);
    await Stream.current.send({});
    expect(projectRev("session")).toBe(20);
    await Stream.current.send({ window: 2 });
    expect(seen).toEqual([undefined]);
    expect(snapshotRev(original)).toBeUndefined();
    expect(isObsoleteSnapshot(original)).toBe(true);
    request.mockResolvedValueOnce(reply(1)).mockResolvedValueOnce(reply(2, { entries: [] }))
      .mockResolvedValueOnce(reply(3, { entries: [] }));
    const current = await speechApi.get("session");
    finish(reply(21));
    const invalidated = await pending;
    expect(snapshotRev(invalidated)).toBeUndefined();
    expect(isObsoleteSnapshot(invalidated)).toBe(true);
    await Stream.current.send({ window: 2 });
    expect(projectRev("session")).toBe(1);
    expect(isObsoleteSnapshot(current)).toBe(false);
    expect(request).toHaveBeenCalledTimes(4);
    const blocked = speechApi.saveProjectDictionary("session", []);
    await expect(blocked).rejects.toBeInstanceOf(ApiError);
    await expect(blocked).rejects.toMatchObject({ code: "invalid_revision", detail: revision });
    expect(request).toHaveBeenCalledTimes(4);

    const dictionary = await speechApi.projectDictionary("session");
    expect(request).toHaveBeenCalledTimes(5);
    const [readUrl, readInit] = request.mock.calls.at(-1)!;
    const readTarget = new URL(readUrl, window.location.href);
    expect(readTarget.pathname).toBe("/projects/session/dictionary");
    expect(readTarget.search).toBe("");
    expect(readInit.method ?? "GET").toBe("GET");
    expect(dictionary).toEqual({ entries: [] });
    expect(dictionarySnapshotRev(dictionary)).toBe(2);
    expect(projectRev("session")).toBe(1);
    const saved = await speechApi.saveProjectDictionary("session", []);
    expect(request).toHaveBeenCalledTimes(6);
    const [url, init] = request.mock.calls.at(-1)!;
    const target = new URL(url, window.location.href);
    expect(target.pathname).toBe("/projects/session/dictionary");
    expect(target.search).toBe("");
    expect(init.method).toBe("PUT");
    expect(init.body).toBe('{"entries":[]}');
    expect(lastHeaders().get(revision)).toBe("2");
    expect(lastHeaders().has("x-dictionary-rev")).toBe(false);
    expect(lastHeaders().get("x-speech-window")).toBe(WINDOW_ID);
    expect(dictionarySnapshotRev(saved)).toBe(3);
    expect(projectRev("session")).toBe(1);
    expect(isObsoleteSnapshot(current)).toBe(false);
    Stream.current.onerror();
    vi.advanceTimersByTime(2000);
    await Stream.current.send({ window: 3 });
    expect(seen).toEqual([undefined, undefined]);
    expect(isObsoleteSnapshot(current)).toBe(true);
    expect(isObsoleteSnapshot(saved)).toBe(true);
    await expect(speechApi.saveProjectDictionary("session", [])).rejects.toMatchObject({ code: "invalid_revision", detail: revision });
    expect(request).toHaveBeenCalledTimes(6);
  } finally {
    window.removeEventListener(PROJECT_CHANGED, observe);
    console.error = originalError;
    console.warn = originalWarn;
  }
});
