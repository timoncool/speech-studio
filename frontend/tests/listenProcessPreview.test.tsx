import "./support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import ListenEditor from "../src/components/listening/ListenEditor";
import ProcessPreview from "../src/components/listening/ProcessPreview";
import { listenApi } from "../src/lib/listen";
import { api, BASE, resetProjectRevisions } from "../src/lib/api";
import i18n from "../src/lib/i18n";

const id = "a".repeat(32);
const project = { kind: "listening", source: "a.wav", created: 1, duration: 10, settings: {}, speakers: {}, lines: [], name: "test", made: null };
const result = () => ({ preview_id: id, project_id: "p", rev: 7, start: 2.25, end: 6, rate: 100,
  tracks: [0, 1].map(index => ({ index, frames: 375 })), expires_at_ms: Date.now() + 5000 });
const streams: Events[] = [];
class Events {
  readonly url: string;
  constructor(url: string) { this.url = url; streams.push(this); }
  close = vi.fn();
  onmessage?: (event: MessageEvent) => void;
  send(data: unknown) { this.onmessage?.(new MessageEvent("message", { data: JSON.stringify(data) })); }
}
const players: Player[] = [];
class Player extends EventTarget {
  constructor() { super(); players.push(this); }
  src = "";
  currentTime = 0;
  volume = 1;
  pause = vi.fn();
  play = vi.fn(async () => {});
  removeAttribute = vi.fn();
}
const transport = vi.fn(async (input: string, init: RequestInit) => {
  const url = new URL(input, location.href).pathname;
  if (url === "/listen/p" || url === "/listen/q") return Response.json(project, { headers: { "x-project-rev": "7" } });
  if (url === "/listen/p/process" && init.method === "POST") return Response.json({ job_id: "job" });
  if (url === "/jobs/job/cancel") return Response.json({ id: "job", status: "cancelled" });
  if (url.startsWith(`/listen/p/process/${id}/`)) return new Response("wav", { headers: { "content-type": "audio/wav" } });
  throw new Error(url);
});
beforeEach(() => {
  vi.spyOn(api, "setupStatus").mockResolvedValue({
    engine_capabilities: { schema: 1, routes: [] },
  } as unknown as Awaited<ReturnType<typeof api.setupStatus>>);
  resetProjectRevisions();
  players.length = 0;
  streams.length = 0;
  transport.mockClear();
  vi.stubGlobal("fetch", transport);
  vi.stubGlobal("EventSource", Events);
  vi.stubGlobal("Audio", Player);
  vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:preview");
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
});
afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

function button(text: string) {
  const found = [...document.querySelectorAll("button")].find(el => el.textContent === text);
  if (!found) throw new Error(text + document.body.textContent);
  return found;
}
async function click(element: Element) { await act(async () => (element as HTMLElement).click()); }
async function change(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
const editor = (pid = "p") => <ListenEditor pid={pid} onBack={vi.fn()} onOpen={vi.fn()} />;
const more = () => document.querySelector<HTMLButtonElement>(`button[aria-haspopup="menu"][aria-label="${i18n.t("nav.editorMore")}"]`)!;
async function open() {
  await click(more());
  const item = button(i18n.t("listenProcess.title"));
  item.focus();
  await click(item);
}
const run = () => click(button(i18n.t("listenProcess.run")));
const rows = () => document.querySelectorAll("dialog button[aria-pressed]");
const done = (value = result()) => act(async () => streams.at(-1)!.send({ type: "done", result: value }));
async function panel() {
  const snapshot = await listenApi.get("p");
  const ui = (rev: number) => <ProcessPreview project={snapshot} rev={rev} pid="p" time={0} limit={10}
    initial={{ start: 2.25, end: 6 }} onClose={vi.fn()} />;
  const mounted = await mount(ui(7));
  await run();
  return { ...mounted, ui };
}

it("selects before recognition, limits playback, posts exact bounds and resets on replacement", async () => {
  const view = await mount(editor());
  await open();
  const [start, end] = document.querySelectorAll<HTMLInputElement>('dialog input[type="number"]');
  await change(document.querySelector<HTMLInputElement>('dialog input[type="range"]')!, "2.25");
  await click(document.querySelectorAll("dialog button[aria-label]")[1]);
  expect(start.value).toBe("2.25");
  await change(end, "2.25");
  expect(rows()).toHaveLength(0);
  await change(end, "11");
  expect(rows()).toHaveLength(0);
  await change(end, "10");
  await click(rows()[0]);
  expect(players[0].currentTime).toBe(2.25);
  await act(async () => {
    players[0].currentTime = 10;
    players[0].dispatchEvent(new Event("timeupdate"));
  });
  expect(players[0].pause).toHaveBeenCalled();
  await run();
  expect(JSON.parse(String(transport.mock.calls.find(([url]) => url.endsWith("/process"))![1].body)))
    .toEqual({ operation: "isolate_speech", model: "roformer", start: 2.25, end: 10, rev: 7 });
  await click(button(i18n.t("listenProcess.reset")));
  expect(start.value).toBe("");
  await change(start, "1");
  await view.rerender(editor("q"));
  await open();
  expect(document.querySelector<HTMLInputElement>('dialog input[type="number"]')!.value).toBe("");
});

it("uses outer word times for backwards selection including marked words", async () => {
  const words = [{ text: "a", start: 2.25, end: 3, cut: true }, { text: "b", start: 4, end: 6, cut: false }];
  transport.mockResolvedValueOnce(Response.json({ ...project, lines: [{ id: "l", speaker: "0", text: "a b", words, start: 2, end: 7 }] },
    { headers: { "x-project-rev": "7" } }));
  await mount(editor());
  const list = document.querySelector("ol")!;
  for (const key of ["ArrowRight", "ArrowRight", "ArrowLeft"]) await act(async () => {
    list.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, shiftKey: key === "ArrowLeft" }));
  });
  await open();
  await run();
  expect(JSON.parse(String(transport.mock.calls.at(-1)![1].body))).toMatchObject({ start: 2.25, end: 6 });
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(document.querySelector("dialog")).toBeNull();
  expect(streams[0].close).toHaveBeenCalled();
});

it("keeps the relative cursor and independent levels across original and two tracks, expires during playback", async () => {
  vi.useFakeTimers();
  await panel();
  expect(streams[0].url).toBe(`${BASE}/jobs/job/events`);
  await done();
  expect(rows()).toHaveLength(3);
  await click(rows()[0]);
  players[0].currentTime = 3.25;
  await click(rows()[1]);
  expect(players[1].currentTime).toBe(1);
  await change(document.querySelectorAll<HTMLInputElement>('dialog input[step="0.01"]')[1], "0.4");
  expect(players[1].volume).toBe(0.4);
  players[1].currentTime = 2;
  await click(rows()[2]);
  expect(players[2]).toMatchObject({ currentTime: 2, volume: 1 });
  await click(rows()[0]);
  expect(players[3].currentTime).toBe(4.25);
  await click(rows()[1]);
  expect(players[4].volume).toBe(0.4);
  await act(async () => { vi.advanceTimersByTime(5001); });
  expect(rows()).toHaveLength(1);
  expect(players[4].pause).toHaveBeenCalled();
  expect(URL.revokeObjectURL).toHaveBeenCalledTimes(3);
});

it("cancels the job, ignores late completion and reports missing model on retry", async () => {
  await panel();
  await click(button(i18n.t("listenProcess.cancel")));
  expect(transport).toHaveBeenCalledWith(`${BASE}/jobs/job/cancel`, expect.objectContaining({ method: "POST" }));
  expect(streams[0].close).toHaveBeenCalled();
  await done();
  expect(rows()).toHaveLength(1);
  await run();
  await act(async () => streams.at(-1)!.send({ type: "error", error: "separator unavailable" }));
  expect(document.body.textContent).toContain(i18n.t("listenProcess.missing"));
});

it("keeps a new preview when the previous cancellation fails late", async () => {
  await panel();
  let resolve!: (response: Response) => void;
  transport.mockImplementationOnce(() => new Promise<Response>(finish => { resolve = finish; }));
  await click(button(i18n.t("listenProcess.cancel")));
  transport.mockResolvedValueOnce(Response.json({ job_id: "retry" }));
  await run();
  await done();
  await act(async () => resolve(Response.json({ error: "project_changed", detail: "changed" }, { status: 409 })));
  expect(rows()).toHaveLength(3);
  expect(document.querySelector('dialog [role="alert"]')).toBeNull();
});

it.each([409, 410, 404])("handles track refusal %i", async status => {
  await panel();
  await done();
  transport.mockResolvedValueOnce(Response.json({ error: "preview_not_found", detail: "gone" }, { status }));
  await click(rows()[1]);
  expect(players[0].play).not.toHaveBeenCalled();
  if (status === 404) expect(rows()[1].hasAttribute("disabled")).toBe(true);
  else expect(rows()).toHaveLength(1);
  expect(document.querySelector('[role="alert"]')).not.toBeNull();
});

it.each([{ project_id: "q" }, { rev: 8 }, { end: 7 }])("rejects mismatched response %o", async mismatch => {
  await panel();
  await done({ ...result(), ...mismatch });
  expect(rows()).toHaveLength(1);
  expect(document.querySelector('[role="alert"]')).not.toBeNull();
});

it("disposes playback when revision changes", async () => {
  const view = await panel();
  await done();
  await click(rows()[1]);
  await view.rerender(view.ui(8));
  expect(players[0].pause).toHaveBeenCalled();
  expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:preview");
  expect(rows()).toHaveLength(0);
});

it("cancels a late POST after closing and never subscribes", async () => {
  const view = await mount(editor());
  await open();
  const [start, end] = document.querySelectorAll<HTMLInputElement>('dialog input[type="number"]');
  await change(start, "1");
  await change(end, "2");
  let resolve!: (response: Response) => void;
  transport.mockImplementationOnce(() => new Promise<Response>(finish => { resolve = finish; }));
  await run();
  await view.unmount();
  await act(async () => resolve(Response.json({ job_id: "job" })));
  expect(transport).toHaveBeenCalledWith(`${BASE}/jobs/job/cancel`, expect.objectContaining({ method: "POST" }));
  expect(streams).toHaveLength(0);
});

it("discards late audio after changing the range and restores focus on Escape", async () => {
  await mount(editor());
  const trigger = more();
  trigger.focus();
  await open();
  const [start, end] = document.querySelectorAll<HTMLInputElement>('dialog input[type="number"]');
  await change(start, "2.25");
  await change(end, "6");
  await run();
  await done({ ...result(), tracks: [{ index: 0, frames: 375 }] });
  expect(rows()).toHaveLength(2);
  let resolve!: (response: Response) => void;
  transport.mockImplementationOnce(() => new Promise<Response>(finish => { resolve = finish; }));
  await click(rows()[1]);
  await change(start, "3");
  await act(async () => resolve(new Response("wav")));
  expect(players[0].play).not.toHaveBeenCalled();
  expect(URL.createObjectURL).not.toHaveBeenCalled();
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(document.activeElement).toBe(trigger);
});

it("rejects an already expired result and surfaces a conflicting POST", async () => {
  await panel();
  await done({ ...result(), expires_at_ms: Date.now() - 1 });
  expect(document.body.textContent).toContain(i18n.t("listenProcess.expired"));
  transport.mockResolvedValueOnce(Response.json({ error: "project_changed", detail: "changed" }, { status: 409 }));
  await run();
  expect(document.body.textContent).toContain(i18n.t("speech.changedElsewhere"));
  expect(streams).toHaveLength(1);
});
