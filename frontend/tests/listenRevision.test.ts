import "./support/initialLanguage";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { dictionarySnapshotRev, getCoded, isObsoleteSnapshot, projectRev, putDictionary,
  resetProjectRevisions, sendCoded, snapshotRev, WINDOW_ID } from "../src/lib/api";
import { listenApi, prepare, recognitionGeneration, type ListenProject } from "../src/lib/listen";
import { speechApi } from "../src/lib/speech";

const transport = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
const document = { kind: "listening", source: "a", settings: { engine: "", lang: "auto" }, made: null } as ListenProject;
const reply = (revision: number | string, body: unknown = document) =>
  Response.json(body, { headers: { "x-project-rev": String(revision) } });
const headers = (index: number) => new Headers(transport.mock.calls[index][1].headers);
const revision = (index: number) => headers(index).get("x-project-rev");
const body = (index: number) => JSON.parse(String(transport.mock.calls[index][1].body));

beforeEach(() => {
  resetProjectRevisions();
  vi.stubGlobal("fetch", transport.mockReset());
});
afterEach(() => { vi.unstubAllGlobals(); });

it("keeps the signed base apart from newer reads, explicit zero and another pid", async () => {
  const job = { ...document, made: { at: 1 }, lines: [{ id: "l0" }] };
  transport.mockResolvedValueOnce(reply(0)).mockResolvedValueOnce(reply(1, { ...job, recognition_generation: 1 }))
    .mockResolvedValueOnce(reply(2, { ...job, recognition_generation: 2 })).mockResolvedValueOnce(reply(9))
    .mockResolvedValueOnce(reply(3, { ...job, recognition_generation: 2 })).mockImplementation(async () => reply(4));
  const legacy = await listenApi.get("p");
  expect(recognitionGeneration(legacy)).toBe(0);
  expect(snapshotRev(legacy)).toBe(0);
  const first = await listenApi.get("p");
  const second = await listenApi.get("p");
  await listenApi.get("q");
  const edited = { ...second, name: "changed" };
  const saved = await listenApi.put("p", edited);
  expect([snapshotRev(saved), recognitionGeneration(saved)]).toEqual([3, 2]);
  expect(body(4)).toEqual(edited);
  await listenApi.put("p", first);
  await listenApi.put("p", edited, 0);
  await listenApi.put("q", { ...legacy });
  expect([4, 5, 6, 7].map(revision)).toEqual(["2", "1", "0", "9"]);
  expect(headers(4).get("x-speech-window")).toBe(WINDOW_ID);
});

it("rejects bad decoded responses before publication and invalid writes before fetch", async () => {
  transport.mockResolvedValueOnce(reply(7));
  const original = await listenApi.get("p");
  for (const value of [-1, 1.5, "1", null, Number.MAX_SAFE_INTEGER + 1]) {
    const invalid = { ...document, recognition_generation: value } as ListenProject;
    transport.mockResolvedValueOnce(reply(8, invalid));
    await expect(listenApi.get("p")).rejects.toMatchObject({ code: "invalid_response" });
    const count = transport.mock.calls.length;
    await expect(listenApi.put("p", invalid)).rejects.toThrow();
    await expect(listenApi.put("p", original, value as number)).rejects.toThrow();
    expect(transport).toHaveBeenCalledTimes(count);
  }
  for (const response of [reply(8, { kind: "speech" }), reply("-1"), reply("1e2"), reply(2 ** 53),
    Response.json(document), new Response("{", { headers: { "x-project-rev": "8" } })]) {
    transport.mockResolvedValueOnce(response);
    await expect(listenApi.get("p")).rejects.toThrow();
  }
  expect(isObsoleteSnapshot(original)).toBe(false);
  const rejection = { error: "project_changed", detail: "new", args: { rev: 8 } };
  transport.mockResolvedValueOnce(Response.json(rejection, { status: 409 }));
  await expect(listenApi.put("p", { ...original })).rejects.toMatchObject({ code: rejection.error, detail: "new", args: rejection.args });
  expect(revision(transport.mock.calls.length - 1)).toBe("7");
});

it("ignores late reads and invalidates JSON still decoding at reconnect", async () => {
  let resolve!: (value: Response) => void;
  transport.mockReturnValueOnce(new Promise(done => { resolve = done; })).mockResolvedValueOnce(reply(4));
  const late = listenApi.get("p");
  const current = await listenApi.get("p");
  resolve(reply(3));
  expect(isObsoleteSnapshot(await late)).toBe(true);
  expect(isObsoleteSnapshot(current)).toBe(false);
  const slow = reply(5);
  let finish!: () => void;
  const started = new Promise<void>(ready => {
    vi.spyOn(slow, "json").mockImplementation(() => new Promise(done => {
      finish = () => done(document);
      ready();
    }));
  });
  transport.mockResolvedValueOnce(slow);
  const pending = listenApi.get("p");
  await started;
  resetProjectRevisions();
  finish();
  const stale = await pending;
  expect(snapshotRev(stale)).toBeUndefined();
  await expect(listenApi.put("p", { ...stale })).rejects.toThrow();
  transport.mockResolvedValueOnce(reply(0));
  await listenApi.get("p");
  await expect(listenApi.put("p", stale, 0)).rejects.toThrow();
  expect(transport).toHaveBeenCalledTimes(4);
});

it("isolates Listening from both project peers and the global dictionary", async () => {
  const token = "a".repeat(64);
  transport.mockResolvedValueOnce(reply(2, { kind: "speech" })).mockResolvedValueOnce(reply(2, { entries: [] }))
    .mockResolvedValueOnce(Response.json({ entries: [] }, { headers: { "x-dictionary-rev": token } }))
    .mockResolvedValueOnce(reply(2)).mockResolvedValueOnce(reply(3)).mockResolvedValueOnce(reply(3, { entries: [] }));
  await speechApi.get("p");
  const dictionary = await getCoded("/projects/p/dictionary");
  const global = await getCoded("/dictionary");
  const listen = await listenApi.get("p");
  await listenApi.put("p", listen);
  expect(projectRev("p")).toBe(2);
  expect(dictionarySnapshotRev(listen)).toBeUndefined();
  expect(dictionarySnapshotRev(global)).toBe(token);
  expect(isObsoleteSnapshot(dictionary)).toBe(false);
  await putDictionary("p", []);
  expect([revision(4), revision(5)]).toEqual(["2", "2"]);
  resetProjectRevisions();
  transport.mockResolvedValueOnce(reply(3));
  await listenApi.get("p");
  await expect(sendCoded("PUT", "/projects/p/dictionary", { entries: [] })).rejects.toMatchObject({ code: "invalid_revision" });
  expect(transport).toHaveBeenCalledTimes(7);
});

it("does not sign auxiliary routes or adopt their responses", async () => {
  transport.mockResolvedValueOnce(reply(5)).mockImplementation(async () => reply(9, { cancelled: true }));
  await listenApi.get("p");
  await listenApi.watchStatus();
  await listenApi.watchStart({} as Parameters<typeof listenApi.watchStart>[0]);
  await listenApi.watchStop();
  await listenApi.upload(new File([], "a.wav"));
  await getCoded("/listen/upload");
  await listenApi.recordStart();
  await listenApi.recordLive();
  await listenApi.recordStop();
  await listenApi.subtitleRules();
  await listenApi.transcribe("p");
  await listenApi.cut("p");
  await listenApi.check("p", "");
  await listenApi.export("p", "txt", true, false);
  await getCoded("/listen/p/audio");
  await speechApi.bookChapter("p", 0);
  await speechApi.fromBook({ id: "p", chapters: [], voice: null });
  await speechApi.cancelBookImport("p");
  transport.mock.calls.forEach((_, i) => {
    expect(revision(i)).toBeNull();
    expect(headers(i).get("x-speech-window")).toBe(WINDOW_ID);
  });
  expect(projectRev("p")).toBeUndefined();
});

it("prepares only a fresh unfinished recording and does not retry a conflict", async () => {
  const start = { engine: "whisper", lang: "en" } as const;
  const made = { ...document, made: { at: 1 } } as ListenProject;
  const ready = { ...document, settings: { ...document.settings, ...start } };
  await prepare("p", made, start);
  await prepare("p", ready, start);
  expect(transport).not.toHaveBeenCalled();
  const fresh = { ...document, reference: "fresh", settings: { ...document.settings, speakers: 3 } };
  transport.mockResolvedValueOnce(reply(1, made)).mockResolvedValueOnce(reply(2, ready))
    .mockResolvedValueOnce(reply(3, fresh)).mockResolvedValueOnce(Response.json({ error: "project_changed" }, { status: 409 }));
  await prepare("p", document, start);
  await prepare("p", document, start);
  await expect(prepare("p", document, start)).rejects.toMatchObject({ code: "project_changed" });
  expect(transport).toHaveBeenCalledTimes(4);
  expect(revision(3)).toBe("3");
  expect(body(3)).toEqual({ ...fresh, settings: { ...fresh.settings, ...start } });
});
