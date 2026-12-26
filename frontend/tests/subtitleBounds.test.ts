import "./support/initialLanguage";
import { act, createElement, useLayoutEffect } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SubtitleBounds from "../src/components/listening/SubtitleBounds";
import { resetProjectRevisions } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { listenApi, VAD_DEFAULTS, type ListenProject } from "../src/lib/listen";
import { decisions, parseSubtitles, type Analysis } from "../src/lib/subtitleBounds";
import { useListenProject } from "../src/lib/useSpeechProject";
import { mount } from "./support/mounted";

const encode = (text: string) => new TextEncoder().encode(text);
const quote = "Привет, \u{1F600}";
const srt = "\uFEFF1\r\n  00:00:01,000  --> 00:00:02,000 X1:2\r\n<i>" + quote + "</i>\r\nмир\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\nМузыка";
const ass = "\uFEFF[V4+ Styles]\r\nFormat: Name, Fontname\r\n[Events]\r\nFormat: Layer, Name, End, Start, Style, Text\r\nComment: 00:00:01,000\r\nDialogue: 0, Оля ,0:00:02.00, 0:00:01.00 ,Default,{\\i1}" + quote + "\\Nмир\r\nDialogue: 1,Б,0:00:04.00,0:00:03.00,X,Музыка";
const revision = { rev: 7, recognition_generation: 2 };
const answer: Analysis = { ...revision, cues: [
  { id: "2", before: [3, 4], state: "unsupported", reason: "no_exact_match" },
  { id: "1", before: [1, 2], state: "ready", reason: "words_and_pause", suggested: [1.1241, 2.2376] },
] };
const project: ListenProject = {
  kind: "listening", version: 1, created: 1, name: "test", duration: 6, origin: "", source: "a.wav",
  settings: { engine: "", lang: "auto", cloud_model: "", speakers: 0, separate: false, filter: false,
    prompt: "", denoise: false, denoise_db: 18, vad: VAD_DEFAULTS },
  speakers: {}, reference: "", fixes: [], made: null, lines: [], recognition_generation: 2,
};
const reply = (rev: number, value = project) => Response.json(value, { headers: { "x-project-rev": String(rev) } });
const fetchMock = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
let editor: ReturnType<typeof useListenProject>;
function Recording({ pid }: { pid: string }) {
  const view = useListenProject(pid);
  useLayoutEffect(() => { editor = view; });
  return createElement(SubtitleBounds, { pid, editor: view, onClose: vi.fn() });
}

beforeEach(() => {
  resetProjectRevisions();
  fetchMock.mockReset().mockResolvedValueOnce(reply(7));
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function open(name = "demo.srt", text = srt) {
  const mounted = await mount(createElement(Recording, { pid: "p" }));
  const { container } = mounted;
  async function select(name: string, text: string) {
    const input = container.querySelector("input")!;
    Object.defineProperty(input, "files", { configurable: true, value: [new File([encode(text)], name)] });
    await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  }
  await select(name, text);
  const buttons = (label: string) => Array.from(container.querySelectorAll("button")).filter(b => b.textContent?.startsWith(label));
  const click = async (label: string) => {
    const button = buttons(label)[0];
    expect(button, container.textContent).toBeDefined();
    expect(button.disabled).toBe(false);
    await act(async () => button.click());
  };
  return { ...mounted, select, click, buttons, analyze: () => click(i18n.t("idea08.analyze")) };
}

it.each([
  ["demo.srt", srt, srt.replace("01,000", "01,124").replace("02,000", "02,238")],
  ["demo.ass", ass, ass.replace("01.00", "01.12").replace("02.00", "02.24")],
])("auditions, accepts, undoes and saves only the two fields of %s", async (name, text, expected) => {
  const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
  const blobs: Blob[] = [];
  vi.spyOn(URL, "createObjectURL").mockImplementation(blob => { blobs.push(blob as Blob); return "blob:test"; });
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
  const ui = await open(name, text);
  fetchMock.mockResolvedValueOnce(Response.json(answer));
  await ui.analyze();
  expect(fetchMock.mock.calls[1][0]).toMatch(/\/listen\/p\/aligned$/);
  expect(JSON.parse(String(fetchMock.mock.calls[1][1].body))).toEqual({ mode: "cue_bounds", ...revision, cues: [
    { id: "1", text: quote + " мир", start: 1, end: 2, ...(text === ass ? { actor: "Оля" } : {}) },
    { id: "2", text: "Музыка", start: 3, end: 4, ...(text === ass ? { actor: "Б" } : {}) },
  ] });
  expect(ui.container.textContent).toContain(i18n.t("idea08.no_exact_match"));
  expect(ui.buttons(i18n.t("idea08.accept"))).toHaveLength(1);
  const audio = ui.container.querySelector("audio")!;
  expect(audio.src).toContain("/listen/p/audio");
  await ui.click(i18n.t("idea08.before"));
  expect(audio.currentTime).toBe(1);
  await ui.click(i18n.t("idea08.after"));
  expect(audio.currentTime).toBe(text === ass ? 1.12 : 1.124);
  expect(play).toHaveBeenCalledTimes(2);
  await ui.click(i18n.t("idea08.accept"));
  await ui.click(i18n.t("speech.undo"));
  expect(ui.buttons(i18n.t("idea08.save", { n: "0" }))[0].disabled).toBe(true);
  await ui.click(i18n.t("idea08.accept"));
  await ui.click(i18n.t("idea08.save", { n: "1" }));
  const bytes = new Uint8Array(await blobs[0].arrayBuffer());
  expect(Array.from(bytes)).toEqual(Array.from(encode(expected)));
  expect(parseSubtitles(name, bytes).entries[0].cue.end).toBe(text === ass ? 2.24 : 2.238);
  expect(fetchMock.mock.calls.slice(1).map(([, init]) => init.method)).toEqual(["POST"]);
  await act(async () => editor.edit(p => ({ ...p, name: "new" })));
  expect(ui.buttons(i18n.t("idea08.save", { n: "1" }))).toHaveLength(0);
  fetchMock.mockResolvedValueOnce(reply(8, { ...project, name: "new" }));
  await act(async () => editor.flushStrict());
});

function delayedResponse() {
  let resolve!: (response: Response) => void;
  const promise = new Promise<Response>(done => { resolve = done; });
  return { promise, resolve };
}

it("waits for the signed save and ignores replies after file or project replacement", async () => {
  const ui = await open();
  await act(async () => editor.edit(p => ({ ...p, name: "draft" })));
  const save = delayedResponse();
  const late = delayedResponse();
  fetchMock.mockReturnValueOnce(save.promise).mockReturnValueOnce(late.promise);
  await ui.analyze();
  expect(fetchMock.mock.calls.map(([, init]) => init.method)).toContain("PUT");
  expect(fetchMock).toHaveBeenCalledTimes(2);
  await act(async () => save.resolve(reply(8, { ...project, name: "draft" })));
  expect(JSON.parse(String(fetchMock.mock.calls[2][1].body)).rev).toBe(8);
  await ui.select("other.ass", ass);
  await act(async () => late.resolve(Response.json({ ...answer, rev: 8 })));
  expect(ui.container.querySelector("ol")).toBeNull();
  fetchMock.mockResolvedValueOnce(Response.json({ error: "project_changed" }, { status: 409 }));
  await ui.analyze();
  expect(ui.container.querySelector("[role=alert]")).not.toBeNull();
  const next = delayedResponse();
  fetchMock.mockReturnValueOnce(next.promise).mockResolvedValueOnce(reply(9, { ...project, source: "b.wav" }));
  await ui.analyze();
  await ui.rerender(createElement(Recording, { pid: "q" }));
  await act(async () => next.resolve(Response.json({ ...answer, rev: 8 })));
  expect(ui.container.querySelector("ol")).toBeNull();
});

it("discards approval when a newer Listening snapshot supersedes the editor", async () => {
  const ui = await open();
  fetchMock.mockResolvedValueOnce(Response.json(answer)).mockResolvedValueOnce(reply(8, { ...project, source: "other.wav" }));
  await ui.analyze();
  await ui.click(i18n.t("idea08.accept"));
  await listenApi.get("p");
  await ui.click(i18n.t("idea08.save", { n: "1" }));
  expect(ui.container.querySelector("ol")).toBeNull();
  expect(ui.container.querySelector("[role=alert]")?.textContent).toBe(i18n.t("idea08.stale"));
  await ui.analyze();
  expect(fetchMock).toHaveBeenCalledTimes(3);
});

it("keeps identical quotes distinct and refuses stale, ambiguous and unsupported changes", () => {
  const block = srt.split("\r\n\r\n")[0];
  const file = parseSubtitles("a.srt", encode(block + "\r\n\r\n" + block.slice(1)));
  expect(file.entries.map(entry => entry.cue.id)).toEqual(["1", "2"]);
  const row = answer.cues[1];
  const match = (other: typeof row) => decisions(file, revision, { ...revision, cues: [row, other] }, 6);
  expect(match({ ...row, id: "2", state: "review", reason: "speech_overlap" })).toEqual([
    { reason: "cue_overlap" }, { reason: "speech_overlap" },
  ]);
  for (const id of ["1", "foreign"]) expect(() => match({ ...row, id })).toThrow();
  expect(() => match({ ...row, id: "2", before: [1, 3] })).toThrow();
  expect(() => decisions(file, revision, { ...answer, cues: [row] }, 6)).toThrow();
  const original = parseSubtitles("a.ass", encode(ass));
  expect(() => decisions(original, revision, { ...answer, recognition_generation: 3 }, 6)).toThrow();
  for (const change of [{ reason: "unknown" }, { suggested: [1.001, 1.002] as [number, number] }, { suggested: undefined }]) {
    expect(decisions(original, revision, { ...answer, cues: [answer.cues[0], { ...row, ...change }] }, 6)[0].suggested).toBeUndefined();
  }
  expect(() => parseSubtitles("a.srt", new Uint8Array([255]))).toThrow();
  expect(() => parseSubtitles("a.ass", encode(ass.replace("Style, Text", "Text, Style")))).toThrow();
});

it("preserves reference alignment", async () => {
  fetchMock.mockReset().mockResolvedValueOnce(Response.json({ lines: [] }));
  expect(await listenApi.aligned("p", "reference")).toEqual({ lines: [] });
  expect(JSON.parse(String(fetchMock.mock.calls[0][1].body))).toEqual({ reference: "reference" });
});
