import "./support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import ProcessPreview from "../src/components/listening/ProcessPreview";
import { listenApi } from "../src/lib/listen";
import { api, resetProjectRevisions } from "../src/lib/api";
import i18n from "../src/lib/i18n";

const previewId = "a".repeat(32);
const file = "processed-" + "b".repeat(64) + ".wav";
const origin = `listen-copy:v1:new1:p:7:2:6:${file}`;
const savePath = `/projects/new1/exports/${file}/save-as`;
const copyPath = `/listen/p/process/${previewId}/copy`;
let listed: string;
const streams: Events[] = [];
class Events {
  constructor() { streams.push(this); }
  close = vi.fn();
  onmessage?: (event: MessageEvent) => void;
}
const save = vi.fn<() => Response>();
const copy = vi.fn<() => Promise<Response>>();
const transport = vi.fn(async (input: string, init: RequestInit) => {
  const path = new URL(input, location.href).pathname;
  if (path === "/listen/p" || path === "/listen/new1") {
    return Response.json({ kind: "listening", source: "source.wav", created: 1, duration: 10, settings: {},
      speakers: {}, lines: [], name: "test", made: null, origin: path === "/listen/p" ? "mic" : origin },
      { headers: { "x-project-rev": "7" } });
  }
  if (path === "/listen/p/process" && init.method === "POST") return Response.json({ job_id: "job" });
  if (path === copyPath && init.method === "POST") {
    expect(JSON.parse(String(init.body))).toEqual({ rev: 7 });
    return copy();
  }
  if (path === savePath && init.method === "POST") return save();
  if (path === "/projects/new1/exports") return Response.json({ files: [{ file: listed, bytes: 100 }] });
  throw new Error(path);
});

beforeEach(() => {
  resetProjectRevisions();
  streams.length = 0;
  listed = file;
  save.mockReset();
  copy.mockReset();
  transport.mockClear();
  vi.stubGlobal("fetch", transport);
  vi.stubGlobal("EventSource", Events);
  vi.spyOn(api, "setupStatus").mockResolvedValue({
    engine_capabilities: { schema: 1, routes: [] },
  } as unknown as Awaited<ReturnType<typeof api.setupStatus>>);
});
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const find = (label: string) => [...document.querySelectorAll("button")].find(el => el.textContent === label);
async function click(label: string) {
  const button = find(label);
  if (!button) throw new Error(label + document.body.textContent);
  await act(async () => button.click());
}

async function panel(pid: string, onCopy = vi.fn()) {
  const project = await listenApi.get(pid);
  return mount(<ProcessPreview project={project} rev={7} pid={pid} time={0} limit={10}
    region={false} initial={{ start: 2, end: 6 }} onClose={vi.fn()} onCopy={onCopy} />);
}

async function preview(count: number) {
  await click(i18n.t("listenProcess.run"));
  const result = { preview_id: previewId, project_id: "p", rev: 7, start: 2, end: 6, rate: 100,
    tracks: Array.from({ length: count }, (_, index) => ({ index, frames: 400 })), expires_at_ms: Date.now() + 60000 };
  await act(async () => {
    streams.at(-1)!.onmessage!(new MessageEvent("message", { data: JSON.stringify({ type: "done", result }) }));
  });
}

it("publishes only on request, then saves the new WAV with cancellation, failure and retry", async () => {
  const open = vi.fn();
  await panel("p", open);
  await preview(2);
  expect(find(i18n.t("listenCopy.create"))).toBeUndefined();
  await preview(1);
  expect(copy).not.toHaveBeenCalled();
  let finish!: (response: Response) => void;
  copy.mockImplementationOnce(() => new Promise<Response>(resolve => { finish = resolve; }));
  const button = find(i18n.t("listenCopy.create"))!;
  await act(async () => { button.click(); button.click(); });
  expect(copy).toHaveBeenCalledTimes(1);
  expect(button.disabled).toBe(true);
  await act(async () => finish(Response.json({ project_id: "new1", export_file: file })));
  expect(save).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
  save.mockReturnValueOnce(Response.json({ path: null }))
    .mockReturnValueOnce(Response.json({ error: "write_failed", detail: "write failed" }, { status: 500 }))
    .mockReturnValueOnce(Response.json({ path: "out.wav" }));
  await click(i18n.t("listenCopy.save"));
  expect(document.querySelector("[role=alert]")).toBeNull();
  expect(document.body.textContent).not.toContain("out.wav");
  await click(i18n.t("listenCopy.save"));
  expect(document.querySelector("[role=alert]")).not.toBeNull();
  await click(i18n.t("listenCopy.save"));
  expect(document.body.textContent).toContain("out.wav");
  expect(save).toHaveBeenCalledTimes(3);
  expect(copy).toHaveBeenCalledTimes(1);
  await click(i18n.t("listenCopy.open"));
  expect(open).toHaveBeenCalledWith("new1");
});

it("reopens an empty transcript and offers only the published file in that project's export list", async () => {
  listed = "other.wav";
  const first = await panel("new1");
  expect(find(i18n.t("listenCopy.save"))).toBeUndefined();
  await first.unmount();
  listed = file;
  await panel("new1");
  save.mockReturnValue(Response.json({ path: "again.wav" }));
  await click(i18n.t("listenCopy.save"));
  expect(document.body.textContent).toContain("again.wav");
  expect(copy).not.toHaveBeenCalled();
});

it("aborts an unfinished copy on close without opening or saving it", async () => {
  const open = vi.fn();
  const view = await panel("p", open);
  await preview(1);
  let finish!: (response: Response) => void;
  copy.mockImplementationOnce(() => new Promise<Response>(resolve => { finish = resolve; }));
  await click(i18n.t("listenCopy.create"));
  const request = transport.mock.calls.find(([url]) => url.endsWith(copyPath));
  expect(request?.[1].signal?.aborted).toBe(false);
  await view.unmount();
  expect(request?.[1].signal?.aborted).toBe(true);
  await act(async () => finish(Response.json({ project_id: "new1", export_file: file })));
  expect(open).not.toHaveBeenCalled();
  expect(save).not.toHaveBeenCalled();
});

it("keeps the original open when publication conflicts", async () => {
  const open = vi.fn();
  await panel("p", open);
  await preview(1);
  copy.mockResolvedValue(Response.json({ error: "project_changed" }, { status: 409 }));
  await click(i18n.t("listenCopy.create"));
  expect(document.querySelector("[role=alert]")).not.toBeNull();
  expect(find(i18n.t("listenCopy.save"))).toBeUndefined();
  expect(open).not.toHaveBeenCalled();
});
