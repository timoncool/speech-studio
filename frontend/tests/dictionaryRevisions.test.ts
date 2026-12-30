import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
  ApiError, dictionarySnapshotRev, getCoded, isObsoleteSnapshot, projectRev, resetProjectRevisions, snapshotRev, WINDOW_ID,
} from "../src/lib/api";
import { newEntry, speechApi, type SpeechProject } from "../src/lib/speech";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));

const request = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
const globalHeader = "x-dictionary-rev";
const projectHeader = "x-project-rev";
const first = "0123456789abcdef".repeat(4);
const second = "0".repeat(64);
const third = "f".repeat(64);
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
const reply = (rev: string | number, body: unknown = { entries: [] }) =>
  Response.json(body, { headers: { [typeof rev === "string" ? globalHeader : projectHeader]: String(rev) } });

function checkRequest(path: string, base?: string | number) {
  const [url, init] = request.mock.calls.at(-1)!;
  const target = new URL(url, window.location.href);
  expect(target.pathname).toBe(path);
  expect(target.search).toBe("");
  expect(init.method ?? "GET").toBe(base === undefined ? "GET" : "PUT");
  const headers = new Headers(init.headers);
  expect(headers.get("x-speech-window")).toBe(WINDOW_ID);
  expect(headers.get(globalHeader)).toBe(typeof base === "string" ? base : null);
  expect(headers.get(projectHeader)).toBe(typeof base === "number" ? String(base) : null);
  return init.body;
}

async function expectBlocked(save: () => Promise<unknown>, header: string) {
  const before = request.mock.calls.length;
  const saving = save();
  await expect(saving).rejects.toBeInstanceOf(ApiError);
  await expect(saving).rejects.toMatchObject({ code: "invalid_revision", detail: header });
  expect(request).toHaveBeenCalledTimes(before);
}

beforeEach(() => {
  resetProjectRevisions();
  request.mockReset();
  vi.stubGlobal("fetch", request);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("sends the exact global base instead of the one read to resolve a conflict", async () => {
  request.mockResolvedValueOnce(reply(first)).mockResolvedValueOnce(reply(second))
    .mockResolvedValueOnce(Response.json({ error: "dictionary_changed" }, { status: 409, headers: { [globalHeader]: third } }))
    .mockResolvedValueOnce(reply(third));
  const old = await speechApi.dictionary();
  const current = await speechApi.dictionary();
  const saving = speechApi.saveDictionary([], first);
  await expect(saving).rejects.toMatchObject({ code: "dictionary_changed" });
  checkRequest("/dictionary", first);
  expect(dictionarySnapshotRev(old)).toBe(first);
  expect(dictionarySnapshotRev(current)).toBe(second);
  expect(isObsoleteSnapshot(current)).toBe(false);
  const saved = await speechApi.saveDictionary([]);
  checkRequest("/dictionary", second);
  expect(dictionarySnapshotRev(saved)).toBe(third);
});

it("keeps explicit bases ahead of both the array and the latest read on a failed save", async () => {
  const entries = [newEntry("Термин", "термин")];
  request.mockResolvedValueOnce(reply(first)).mockResolvedValueOnce(reply(0))
    .mockResolvedValueOnce(reply(second, { entries })).mockResolvedValueOnce(reply(1, { entries }))
    .mockResolvedValueOnce(reply(1, speechProject))
    .mockResolvedValueOnce(Response.json({ error: "invalid_revision", detail: "token" }, { status: 400, headers: { [globalHeader]: third } }))
    .mockResolvedValueOnce(new Response("down", { status: 503, headers: { [projectHeader]: "9" } }));
  await speechApi.dictionary();
  await speechApi.projectDictionary("A");
  const global = await speechApi.dictionary();
  const local = await speechApi.projectDictionary("A");
  await speechApi.get("A");
  const globalSave = speechApi.saveDictionary(global.entries, first);
  await expect(globalSave).rejects.toBeInstanceOf(ApiError);
  await expect(globalSave).rejects.toMatchObject({ code: "invalid_revision", detail: "token" });
  expect(request).toHaveBeenCalledTimes(6);
  expect(checkRequest("/dictionary", first)).toBe(JSON.stringify({ entries }));
  const localSave = speechApi.saveProjectDictionary("A", local.entries, 0);
  await expect(localSave).rejects.toBeInstanceOf(ApiError);
  await expect(localSave).rejects.toMatchObject({ code: "http_503", detail: "down" });
  expect(request).toHaveBeenCalledTimes(7);
  expect(checkRequest("/projects/A/dictionary", 0)).toBe(JSON.stringify({ entries }));
  expect([global, local].map(isObsoleteSnapshot)).toEqual([false, false]);
  expect(global.entries).toEqual(entries);
  expect(local.entries).toEqual(entries);
  expect(projectRev("A")).toBe(1);
});

it("round trips all 501 rules including a multiline 80 KiB tail, then clears each dictionary explicitly", async () => {
  const entries = Array.from({ length: 501 }, (_, index) => newEntry(`Слово ${index}`, "строка\nещё строка"));
  entries[500].note = "я".repeat(40 * 1024);
  request.mockResolvedValueOnce(reply(first, { entries })).mockResolvedValueOnce(reply(0, { entries }))
    .mockResolvedValueOnce(reply(second, { entries })).mockResolvedValueOnce(reply(1, { entries }))
    .mockResolvedValueOnce(reply(third)).mockResolvedValueOnce(reply(2));
  const global = await speechApi.dictionary();
  checkRequest("/dictionary");
  const local = await speechApi.projectDictionary("global");
  checkRequest("/projects/global/dictionary");
  expect(global.entries).toEqual(entries);
  expect(local.entries).toEqual(entries);
  expect([global, local].map(dictionarySnapshotRev)).toEqual([first, 0]);
  expect([global, local].map(snapshotRev)).toEqual([undefined, 0]);
  expect(Reflect.ownKeys(global)).toEqual(["entries"]);
  expect([global.entries, { ...local }, null].map(dictionarySnapshotRev)).toEqual([undefined, undefined, undefined]);
  const saved = await speechApi.saveDictionary(global.entries);
  expect(JSON.parse(String(checkRequest("/dictionary", first)))).toEqual({ entries });
  const savedLocal = await speechApi.saveProjectDictionary("global", local.entries);
  expect(JSON.parse(String(checkRequest("/projects/global/dictionary", 0)))).toEqual({ entries });
  expect([saved, savedLocal].map(dictionarySnapshotRev)).toEqual([second, 1]);
  const cleared = await speechApi.saveDictionary([], second);
  expect(checkRequest("/dictionary", second)).toBe('{"entries":[]}');
  const clearedLocal = await speechApi.saveProjectDictionary("global", [], 1);
  expect(checkRequest("/projects/global/dictionary", 1)).toBe('{"entries":[]}');
  expect([cleared, clearedLocal].map(dictionarySnapshotRev)).toEqual([third, 2]);
});

it("keeps slow headers and slow JSON tied to their requests, without ordering hashes by value", async () => {
  let finish!: (response: Response) => void;
  let finishJson!: (body: unknown) => void;
  const slow = reply(first);
  vi.spyOn(slow, "json").mockReturnValue(new Promise(resolve => { finishJson = resolve; }));
  request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce(slow).mockResolvedValueOnce(reply(second))
    .mockResolvedValueOnce(reply(8)).mockResolvedValueOnce(reply(third));
  const pending = speechApi.dictionary();
  const pendingJson = speechApi.dictionary();
  const current = await speechApi.dictionary();
  const local = await speechApi.projectDictionary("A");
  finish(reply(third));
  finishJson({ entries: [] });
  const answers = [await pending, await pendingJson, current, local];
  expect(answers.map(dictionarySnapshotRev)).toEqual([third, first, second, 8]);
  expect(answers.map(isObsoleteSnapshot)).toEqual([true, true, false, false]);
  await speechApi.saveDictionary([]);
  checkRequest("/dictionary", second);
  expect(isObsoleteSnapshot(local)).toBe(false);
});

it("keeps project copies independent by pid and advances only the peer at the actual PUT base", async () => {
  request.mockResolvedValueOnce(reply(4, speechProject)).mockResolvedValueOnce(reply(6))
    .mockResolvedValueOnce(reply(Number.MAX_SAFE_INTEGER)).mockResolvedValueOnce(reply(7))
    .mockResolvedValueOnce(reply(8, speechProject)).mockResolvedValueOnce(reply(9))
    .mockResolvedValueOnce(Response.json({ error: "project_changed" }, { status: 409 }));
  const project = await speechApi.get("A");
  expect(dictionarySnapshotRev(project)).toBeUndefined();
  const a = await speechApi.projectDictionary("A");
  const b = await speechApi.projectDictionary("B");
  expect(projectRev("A")).toBe(4);
  const saved = await speechApi.saveProjectDictionary("A", [], 0);
  checkRequest("/projects/A/dictionary", 0);
  expect(projectRev("A")).toBe(4);
  expect([a, b, saved].map(dictionarySnapshotRev)).toEqual([6, Number.MAX_SAFE_INTEGER, 7]);
  await speechApi.get("A");
  await speechApi.saveProjectDictionary("A", [], 8);
  checkRequest("/projects/A/dictionary", 8);
  expect(projectRev("A")).toBe(9);
  await expect(speechApi.saveProjectDictionary("B", [])).rejects.toMatchObject({ code: "project_changed" });
  checkRequest("/projects/B/dictionary", Number.MAX_SAFE_INTEGER);
  expect(isObsoleteSnapshot(b)).toBe(false);
});

it("does not lend a new GET's base to an older array or retry conflicts", async () => {
  const entries = [newEntry("Слово", "слово")];
  request.mockResolvedValueOnce(reply(first, { entries })).mockResolvedValueOnce(reply(second))
    .mockResolvedValueOnce(Response.json({ error: "dictionary_changed" }, { status: 409, headers: { [globalHeader]: third } }))
    .mockResolvedValueOnce(reply(1, { entries })).mockResolvedValueOnce(reply(2))
    .mockResolvedValueOnce(Response.json({ error: "project_changed" }, { status: 409, headers: { [projectHeader]: "9" } }));
  const global = await speechApi.dictionary();
  const currentGlobal = await speechApi.dictionary();
  const globalSave = speechApi.saveDictionary(global.entries);
  await expect(globalSave).rejects.toBeInstanceOf(ApiError);
  await expect(globalSave).rejects.toMatchObject({ code: "dictionary_changed" });
  expect(request).toHaveBeenCalledTimes(3);
  expect(checkRequest("/dictionary", first)).toBe(JSON.stringify({ entries }));
  expect(global.entries).toEqual(entries);
  expect(isObsoleteSnapshot(currentGlobal)).toBe(false);
  const local = await speechApi.projectDictionary("A");
  const currentLocal = await speechApi.projectDictionary("A");
  const localSave = speechApi.saveProjectDictionary("A", local.entries);
  await expect(localSave).rejects.toBeInstanceOf(ApiError);
  await expect(localSave).rejects.toMatchObject({ code: "project_changed" });
  expect(request).toHaveBeenCalledTimes(6);
  expect(checkRequest("/projects/A/dictionary", 1)).toBe(JSON.stringify({ entries }));
  expect(local.entries).toEqual(entries);
  expect(isObsoleteSnapshot(currentLocal)).toBe(false);
  expect(projectRev("A")).toBeUndefined();
});

it("requires a full read of the target, not a project save, page, chunk, import or another dictionary", async () => {
  const entries = [newEntry("Текст", "текст")];
  const document = { ...speechProject, dictionary: entries };
  request.mockResolvedValueOnce(reply(1, document))
    .mockResolvedValueOnce(reply(2, document))
    .mockResolvedValueOnce(reply(first, { entries, source: "test" }));
  const project = await speechApi.get("A");
  await speechApi.put("A", project);
  const body = JSON.parse(String(checkRequest("/projects/A", 1)));
  expect(body).not.toHaveProperty("dictionary");
  expect({ ...body, dictionary: entries }).toStrictEqual(document);
  expect(project.dictionary).toEqual(entries);
  expect(projectRev("A")).toBe(2);
  const imported = await speechApi.importDictionary(new File(["{}"], "rules.json"));
  await expectBlocked(() => speechApi.saveDictionary(imported.entries, first), globalHeader);
  await expectBlocked(() => speechApi.saveProjectDictionary("A", entries), projectHeader);
  await expectBlocked(() => speechApi.saveProjectDictionary("bad-id", entries, 2), projectHeader);
  for (const [path, rev] of [["/dictionary", first], ["/projects/A/dictionary", 2]] as const) {
    request.mockResolvedValueOnce(reply(rev, { entries })).mockResolvedValueOnce(reply(rev, { entries, next: 1 }));
    await getCoded(path + "?from=0&limit=1");
    await getCoded(path);
  }
  await expectBlocked(() => speechApi.saveDictionary([]), globalHeader);
  await expectBlocked(() => speechApi.saveProjectDictionary("A", [], 2), projectHeader);
  request.mockResolvedValueOnce(reply(0)).mockResolvedValueOnce(reply(first)).mockResolvedValueOnce(reply(2));
  const other = await speechApi.projectDictionary("B");
  await expectBlocked(() => speechApi.saveDictionary(entries, first), globalHeader);
  await expectBlocked(() => speechApi.saveProjectDictionary("A", [], 0), projectHeader);
  const global = await speechApi.dictionary();
  await expectBlocked(() => speechApi.saveProjectDictionary("A", entries, 2), projectHeader);
  const local = await speechApi.projectDictionary("A");
  await expectBlocked(() => speechApi.saveProjectDictionary("A", other.entries), projectHeader);
  await expectBlocked(() => speechApi.saveProjectDictionary("A", global.entries), projectHeader);
  await expectBlocked(() => speechApi.saveDictionary(local.entries), globalHeader);
});

it("rejects project documents and mixed responses without publishing either dictionary revision", async () => {
  for (const body of [speechProject, { ...speechProject, entries: [newEntry()] }]) {
    request.mockResolvedValueOnce(reply(first, body)).mockResolvedValueOnce(reply(0, body));
    for (const read of [speechApi.dictionary, () => speechApi.projectDictionary("A")]) {
      const reading = read();
      await expect(reading).rejects.toBeInstanceOf(ApiError);
      await expect(reading).rejects.toMatchObject({ code: "invalid_response" });
    }
    await expectBlocked(() => speechApi.saveDictionary([], first), globalHeader);
    await expectBlocked(() => speechApi.saveProjectDictionary("A", [], 0), projectHeader);
  }
  request.mockResolvedValueOnce(reply(first)).mockResolvedValueOnce(reply(0))
    .mockResolvedValueOnce(reply(second, { ...speechProject, entries: [] }))
    .mockResolvedValueOnce(reply(1, { ...speechProject, entries: [] }));
  const current = [await speechApi.dictionary(), await speechApi.projectDictionary("A")];
  await expect(speechApi.saveDictionary([])).rejects.toMatchObject({ code: "invalid_response" });
  await expect(speechApi.saveProjectDictionary("A", [])).rejects.toMatchObject({ code: "invalid_response" });
  expect(current.map(isObsoleteSnapshot)).toEqual([false, false]);
});

it("does not unlock writes with explicit old bases or JSON decoded after a reset", async () => {
  const entries = [newEntry("До", "после")];
  let finish!: () => void;
  const bodyReady = new Promise<void>(resolve => { finish = resolve; });
  const global = reply(first);
  const local = reply(7);
  vi.spyOn(global, "json").mockReturnValue(bodyReady.then(() => ({ entries: [...entries] })));
  vi.spyOn(local, "json").mockReturnValue(bodyReady.then(() => ({ entries: [...entries] })));
  request.mockResolvedValueOnce(global).mockResolvedValueOnce(local).mockResolvedValueOnce(reply(7, speechProject));
  const pending = Promise.all([speechApi.dictionary(), speechApi.projectDictionary("A")]);
  await speechApi.get("A");
  expect(global.json).toHaveBeenCalledOnce();
  expect(local.json).toHaveBeenCalledOnce();
  await expectBlocked(() => speechApi.saveDictionary(entries, first), globalHeader);
  await expectBlocked(() => speechApi.saveProjectDictionary("A", entries, 7), projectHeader);
  resetProjectRevisions();
  finish();
  const stale = await pending;
  expect(stale.map(isObsoleteSnapshot)).toEqual([true, true]);
  expect(stale.map(dictionarySnapshotRev)).toEqual([undefined, undefined]);
  await expectBlocked(() => speechApi.saveDictionary([]), globalHeader);
  await expectBlocked(() => speechApi.saveProjectDictionary("A", []), projectHeader);
  await expectBlocked(() => speechApi.saveDictionary(entries, first), globalHeader);
  await expectBlocked(() => speechApi.saveProjectDictionary("A", entries, 7), projectHeader);
});

it("fences both dictionaries on reconnect and refuses to clear them after losing their bases", async () => {
  let finish!: (response: Response) => void;
  request.mockResolvedValueOnce(reply(first)).mockResolvedValueOnce(reply(8))
    .mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce(reply(second)).mockResolvedValueOnce(reply(0));
  const global = await speechApi.dictionary();
  const local = await speechApi.projectDictionary("A");
  const pending = speechApi.saveDictionary([], first);
  resetProjectRevisions();
  await expectBlocked(() => speechApi.saveDictionary([], first), globalHeader);
  await expectBlocked(() => speechApi.saveProjectDictionary("A", [], 8), projectHeader);
  await expect(speechApi.saveDictionary([])).rejects.toMatchObject({ code: "invalid_revision" });
  await expect(speechApi.saveProjectDictionary("A", [])).rejects.toMatchObject({ code: "invalid_revision" });
  const fresh = [await speechApi.dictionary(), await speechApi.projectDictionary("A")];
  finish(reply(third));
  const stale = [global, local, await pending];
  expect(stale.map(isObsoleteSnapshot)).toEqual([true, true, true]);
  expect(stale.map(dictionarySnapshotRev)).toEqual([undefined, undefined, undefined]);
  expect(fresh.map(dictionarySnapshotRev)).toEqual([second, 0]);
  expect(fresh.map(isObsoleteSnapshot)).toEqual([false, false]);
  await expect(speechApi.saveDictionary(global.entries)).rejects.toBeInstanceOf(ApiError);
  await expect(speechApi.saveProjectDictionary("A", local.entries)).rejects.toBeInstanceOf(ApiError);
  expect(request).toHaveBeenCalledTimes(5);
});

it("rejects missing, swapped, duplicated and malformed revisions without replacing the last valid base", async () => {
  request.mockResolvedValueOnce(reply(first)).mockResolvedValueOnce(reply(0));
  const current = [await speechApi.dictionary(), await speechApi.projectDictionary("A")];
  for (const token of ["", first.slice(1), first + "0", first.toUpperCase(), "g".repeat(64), first + ", " + second]) {
    request.mockResolvedValueOnce(reply(token));
    await expect(speechApi.dictionary()).rejects.toMatchObject({ code: "invalid_revision", detail: globalHeader });
    await expect(speechApi.saveDictionary([], token)).rejects.toMatchObject({ code: "invalid_revision" });
  }
  const duplicate = reply(first);
  duplicate.headers.append(globalHeader, first);
  request.mockResolvedValueOnce(duplicate);
  await expect(speechApi.dictionary()).rejects.toMatchObject({ code: "invalid_revision" });
  for (const token of ["-1", "1.5", "1e2", "9007199254740992", "1, 2"]) {
    request.mockResolvedValueOnce(Response.json({ entries: [] }, { headers: { [projectHeader]: token } }));
    await expect(speechApi.projectDictionary("A")).rejects.toMatchObject({ code: "invalid_revision", detail: projectHeader });
  }
  for (const base of [-1, 1.5, NaN, Infinity, Number.MAX_SAFE_INTEGER + 1]) {
    await expect(speechApi.saveProjectDictionary("A", [], base)).rejects.toMatchObject({ code: "invalid_revision" });
  }
  request.mockResolvedValueOnce(reply(3)).mockResolvedValueOnce(reply(second))
    .mockResolvedValueOnce(Response.json({ entries: [] })).mockResolvedValueOnce(Response.json({ entries: [] }));
  await expect(speechApi.dictionary()).rejects.toBeInstanceOf(ApiError);
  await expect(speechApi.projectDictionary("A")).rejects.toBeInstanceOf(ApiError);
  await expect(speechApi.saveDictionary([])).rejects.toBeInstanceOf(ApiError);
  await expect(speechApi.saveProjectDictionary("A", [])).rejects.toBeInstanceOf(ApiError);
  expect(current.map(isObsoleteSnapshot)).toEqual([false, false]);
});

it("does not publish failed, incomplete or undecodable responses", async () => {
  request.mockResolvedValueOnce(reply(first)).mockResolvedValueOnce(reply(3))
    .mockResolvedValueOnce(reply(second, {})).mockResolvedValueOnce(reply(4, { entries: null }))
    .mockResolvedValueOnce(new Response("{", { headers: { [globalHeader]: third } }))
    .mockResolvedValueOnce(Response.json({ error: "invalid_revision" }, { status: 400, headers: { [projectHeader]: "8" } }))
    .mockResolvedValueOnce(new Response("down", { status: 503, headers: { [globalHeader]: third } }))
    .mockResolvedValueOnce(reply(second)).mockResolvedValueOnce(reply(5));
  const current = [await speechApi.dictionary(), await speechApi.projectDictionary("A")];
  await expect(speechApi.dictionary()).rejects.toBeInstanceOf(ApiError);
  await expect(speechApi.saveProjectDictionary("A", [])).rejects.toBeInstanceOf(ApiError);
  await expect(speechApi.saveDictionary([])).rejects.toThrow();
  await expect(speechApi.saveProjectDictionary("A", [])).rejects.toMatchObject({ code: "invalid_revision" });
  await expect(speechApi.saveDictionary([])).rejects.toMatchObject({ code: "http_503" });
  expect(current.map(isObsoleteSnapshot)).toEqual([false, false]);
  await speechApi.saveDictionary([]);
  checkRequest("/dictionary", first);
  await speechApi.saveProjectDictionary("A", []);
  checkRequest("/projects/A/dictionary", 3);
});

it("ignores pages, import, counts and nested routes even if they return revision headers", async () => {
  request.mockResolvedValueOnce(reply(first)).mockResolvedValueOnce(reply(3));
  const current = [await speechApi.dictionary(), await speechApi.projectDictionary("A")];
  for (const [path, rev] of [["/dictionary", second], ["/projects/A/dictionary", 7]] as const) {
    for (const query of ["from=0", "limit=501", "rev=1"]) {
      request.mockResolvedValueOnce(reply(rev));
      expect(dictionarySnapshotRev(await getCoded(path + "?" + query))).toBeUndefined();
    }
    request.mockResolvedValueOnce(reply(rev, { entries: [], more: false, total: 0 }));
    expect(dictionarySnapshotRev(await getCoded(path))).toBeUndefined();
  }
  const file = new File(["{}"], "rules.json");
  request.mockResolvedValueOnce(reply(second, { entries: [], source: "test" }))
    .mockResolvedValueOnce(Response.json({ error: "bad_file" }, { status: 400, headers: { [globalHeader]: third } }))
    .mockResolvedValueOnce(reply(7)).mockResolvedValueOnce(reply(8));
  expect(dictionarySnapshotRev(await speechApi.importDictionary(file))).toBeUndefined();
  await expect(speechApi.importDictionary(file)).rejects.toMatchObject({ code: "bad_file" });
  expect(dictionarySnapshotRev(await speechApi.dictionaryCounts("A"))).toBeUndefined();
  expect(dictionarySnapshotRev(await speechApi.tryRule("A", { phrase: "", rule: newEntry(), voice: null }))).toBeUndefined();
  expect(current.map(isObsoleteSnapshot)).toEqual([false, false]);
});
