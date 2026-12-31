import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, projectRev, resetProjectRevisions, WINDOW_ID } from "../src/lib/api";
import { useBookPreview } from "../src/lib/bookOperation";
import { speechApi, type BookPreview } from "../src/lib/speech";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock(import("../src/lib/engines"), async importOriginal => ({
  ...await importOriginal(),
  useEngines: () => [{
    id: "supertonic", name: "Supertonic", unavailable: null, needs_voice: false, languages: [],
    params: [], seed_modes: [], tag_format: "", tags: [], sentence_tags: [], glued_tags: [],
    direction: false, direction_presets_only: false, clone: "", continuation: false, streaming: false,
    deterministic_seed: true, max_chars: 1000, presets: [], ref_text_required: false, ref_max_secs: null,
    reads: { stress: false, yo: false, phonemes: false, accent: false },
  }],
}));
vi.mock("../src/components/speech/PodcastWriter", () => ({ default: () => null }));
vi.mock("../src/components/speech/RenderLibrary", () => ({ default: () => null }));
vi.mock("../src/components/BatchList", () => ({ default: () => null }));

const { default: BookImport } = await vi.importActual<{
  default: ComponentType<{
    preview: BookPreview; into?: string; beforeSubmit?: () => Promise<void>;
    onClose: () => void; onCreated: (pid: string) => void;
  }>;
}>("../src/components/speech/BookImport");
const { default: ProjectsHome } = await vi.importActual<{
  default: ComponentType<{ onOpen: (pid: string) => void }>;
}>("../src/components/speech/ProjectsHome");

const book: BookPreview = {
  id: "cached", title: "Book", author: "Author", lang: "en", cover: false,
  chapters: [1, 2].map(index => ({ index, title: String(index), chars: 10, est_secs: 5, head: "Intro", skip: null })),
  removed: { notes: 0, links: 0 }, names: [{ name: "Ada", count: 2 }],
};
const stats = { kept: 1, added: 2, dropped: 3, dropped_voiced: 1 };
const file = new File(["text"], "book.epub");
const request = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
const uploads: Upload[] = [];
const onCreated = vi.fn();
const onClose = vi.fn();
let container: HTMLDivElement;
let root: Root;

class Upload {
  headers = new Headers();
  upload = { onload: () => {} };
  open = vi.fn();
  send = vi.fn<(form: FormData) => void>();
  onabort = vi.fn();
  abort = vi.fn(() => this.onabort());
  onload = vi.fn();
  status = 200;
  responseText = "";
  constructor() { uploads.push(this); }
  setRequestHeader(key: string, value: string) { this.headers.append(key, value); }
  finish(value: unknown, status = 200) {
    this.status = status;
    this.responseText = JSON.stringify(value);
    this.onload();
  }
}

function pendingResponse() {
  let resolve!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise<Response>(done => { resolve = done; }));
  return (body: unknown, status = 200) => resolve(Response.json(body, { status }));
}

function checkWindow(headers: Headers) {
  expect(headers.get("x-speech-window")).toBe(WINDOW_ID);
  expect(headers.has("x-speech-agent")).toBe(false);
  expect(headers.has("origin")).toBe(false);
}

function operationId(headers: Headers) {
  checkWindow(headers);
  const id = headers.get("x-book-import-id")!;
  expect(id).toMatch(/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/);
  expect(id).not.toBe(WINDOW_ID);
  return id;
}

function post(index: number, path: string) {
  const [url, init] = request.mock.calls[index];
  expect(new URL(url, window.location.href).pathname).toBe(path);
  expect(init.method).toBe("POST");
  checkWindow(new Headers(init.headers));
  return init;
}

beforeEach(() => {
  uploads.length = 0;
  resetProjectRevisions();
  request.mockReset();
  onClose.mockReset();
  onCreated.mockReset();
  vi.stubGlobal("fetch", request);
  vi.stubGlobal("XMLHttpRequest", Upload);
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function picker() {
  let latest!: ReturnType<typeof useBookPreview>;
  function Picker() {
    latest = useBookPreview();
    return null;
  }
  act(() => root.render(createElement(Picker)));
  const start = (selected = file) => {
    let result!: Promise<BookPreview | null>;
    act(() => { result = latest.start(selected); });
    return result;
  };
  return { start, state: () => latest };
}

it("uploads multipart with a full operation id, aborts locally and fences replacements and unmount", async () => {
  const { start, state } = picker();
  const first = start();
  const upload = uploads[0];
  expect(state().phase).toBe("uploading");
  expect(upload.open).toHaveBeenCalledWith("POST", expect.stringMatching(/\/books\/preview$/));
  expect(upload.headers.has("content-type")).toBe(false);
  expect((upload.send.mock.calls[0][0].get("file") as File).name).toBe(file.name);
  const id = operationId(upload.headers);
  await act(() => state().cancel());
  expect(upload.abort).toHaveBeenCalledOnce();
  expect(await first).toBeNull();
  expect(state().phase).toBe("cancelled");
  expect(request).not.toHaveBeenCalled();
  const second = start();
  act(() => uploads[1].upload.onload());
  expect(state().phase).toBe("processing");
  const third = start(new File(["new"], "next.pdf"));
  await act(async () => { uploads[1].finish(book); });
  expect(await second).toBeNull();
  expect(state().phase).toBe("uploading");
  expect(state().error).toBeNull();
  expect(new Set([id, ...uploads.slice(1).map(item => operationId(item.headers))]).size).toBe(3);
  act(() => root.render(null));
  expect(uploads[2].abort).toHaveBeenCalledOnce();
  expect(await third).toBeNull();
});

it("cancels only the uploaded operation after acknowledgement and allows retry", async () => {
  const { start, state } = picker();
  const preview = start();
  const upload = uploads[0];
  act(() => upload.upload.onload());
  const finish = pendingResponse();
  act(() => { void state().cancel(); void state().cancel(); });
  expect(state().phase).toBe("canceling");
  expect(upload.abort).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledOnce();
  post(0, `/books/imports/${operationId(upload.headers)}/cancel`);
  await act(async () => { finish({ cancelled: true }); });
  expect(await preview).toBeNull();
  expect(upload.abort).toHaveBeenCalledOnce();
  expect(state().phase).toBe("cancelled");
  const retry = start();
  await act(async () => { uploads[1].finish(book); });
  expect(await retry).toEqual(book);
  expect(state().phase).toBeNull();
});

it.each([409, 404, 202, 200, 0])("retains the preview and offers another cancel after unconfirmed cancellation (%i)", async status => {
  const { start, state } = picker();
  const preview = start();
  const upload = uploads[0];
  const id = operationId(upload.headers);
  act(() => upload.upload.onload());
  if (!status) request.mockRejectedValueOnce(new TypeError("network " + id));
  else request.mockResolvedValueOnce(Response.json({ error: "committing", detail: id, cancelled: status !== 200 }, { status }));
  await act(() => state().cancel());
  expect(state().phase).toBe("processing");
  expect(state().error).toBeTruthy();
  expect(state().error).not.toContain(id);
  expect(upload.abort).not.toHaveBeenCalled();
  const late = pendingResponse();
  act(() => { void state().cancel(); });
  post(1, `/books/imports/${id}/cancel`);
  await act(async () => { upload.finish(book); });
  await act(async () => { late({ cancelled: true }); });
  expect(await preview).toEqual(book);
  expect(state().phase).toBeNull();
  expect(state().error).toBeNull();
  expect(upload.abort).not.toHaveBeenCalled();
});

it("keeps the original dictionary arrays' independent bases across book responses", async () => {
  const globalBase = "a".repeat(64);
  const headers = { "x-dictionary-rev": "f".repeat(64), "x-project-rev": "99" };
  request.mockResolvedValueOnce(Response.json({ entries: [] }, { headers: { "x-dictionary-rev": globalBase } }))
    .mockResolvedValueOnce(Response.json({ entries: [] }, { headers: { "x-project-rev": "7" } }))
    .mockResolvedValueOnce(Response.json({ kind: "speech" }, { headers: { "x-project-rev": "3" } }))
    .mockResolvedValueOnce(Response.json({ project_id: "A", stats, backup: "copy" }, { headers }))
    .mockResolvedValueOnce(Response.json({ entries: [] }, { headers: { "x-dictionary-rev": "b".repeat(64) } }))
    .mockResolvedValueOnce(Response.json({ entries: [] }, { headers: { "x-project-rev": "8" } }))
    .mockResolvedValueOnce(Response.json({ entries: [] }, { headers: { "x-dictionary-rev": "c".repeat(64) } }))
    .mockResolvedValueOnce(Response.json({ entries: [] }, { headers: { "x-project-rev": "9" } }));
  const global = await speechApi.dictionary();
  const local = await speechApi.projectDictionary("A");
  await speechApi.get("A");
  const reading = speechApi.bookPreview(file);
  uploads[0].finish(book);
  const preview = await reading;
  const result = await speechApi.fromBook({ id: preview.id, into: "A", voice: null, chapters: [{ index: 1 }], names: ["Ada"] });
  expect(result).toEqual({ project_id: "A", stats, backup: "copy" });
  const submit = post(3, "/projects/from-book");
  expect(operationId(new Headers(submit.headers))).not.toBe(operationId(uploads[0].headers));
  expect(JSON.parse(String(submit.body))).toMatchObject({ summary_only: true, names: ["Ada"] });
  expect(request).toHaveBeenCalledTimes(4);
  expect(projectRev("A")).toBe(3);
  await speechApi.dictionary();
  await speechApi.projectDictionary("A");
  await speechApi.saveDictionary(global.entries);
  await speechApi.saveProjectDictionary("A", local.entries);
  const puts = request.mock.calls.filter(([, init]) => init.method === "PUT");
  expect(puts.map(([url]) => new URL(url, window.location.href).pathname)).toEqual(["/dictionary", "/projects/A/dictionary"]);
  expect(new Headers(puts[0][1].headers).get("x-dictionary-rev")).toBe(globalBase);
  expect(new Headers(puts[1][1].headers).get("x-project-rev")).toBe("7");
  expect(projectRev("A")).toBe(3);
});

function renderForm(into?: string, beforeSubmit?: () => Promise<void>) {
  act(() => root.render(createElement(BookImport, { preview: book, into, beforeSubmit, onClose, onCreated })));
}

function button(key: string) {
  return [...container.querySelectorAll("button")].find(element => element.textContent === key)!;
}

async function click(element: HTMLElement) {
  await act(async () => { element.click(); });
}

function typeText(input: HTMLInputElement | HTMLTextAreaElement, text: string) {
  Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!.call(input, text);
  act(() => { input.dispatchEvent(new Event("input", { bubbles: true })); });
}

it("shows the selected filename in ProjectsHome, releases the old tab and opens only the current preview", async () => {
  vi.spyOn(api, "hwPresets").mockResolvedValue({
    presets: [], current: "local",
    hardware: { platform: "windows", gpuName: "", totalVramGb: 0, totalRamGb: 16, hasGpu: false, recommended: "local", reason: "" },
  });
  request.mockResolvedValueOnce(Response.json({ projects: [] }));
  await act(async () => { root.render(createElement(ProjectsHome, { onOpen: onCreated })); });
  const choose = () => {
    const input = container.querySelector<HTMLInputElement>('input[accept^=".epub"]')!;
    Object.defineProperty(input, "files", { value: [file] });
    act(() => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  };
  await click(button("speech.way_book"));
  choose();
  expect(container.querySelector('[role="status"]')!.textContent).toContain(file.name);
  act(() => uploads[0].upload.onload());
  expect(container.textContent).toContain("book.processing");
  await click(button("speech.way_text"));
  expect(container.querySelector<HTMLButtonElement>('button[aria-label="uxhome.editor"]')!.disabled).toBe(false);
  await act(async () => { uploads[0].finish(book); });
  expect(container.querySelector('[role="dialog"]')).toBeNull();
  await click(button("speech.way_book"));
  choose();
  await act(async () => { uploads[1].finish(book); });
  expect(container.querySelector('[role="dialog"]')).not.toBeNull();
});

it("keeps the edited chapter and selection across a late read, confirmed cancellation and resubmission", async () => {
  renderForm();
  const edit = container.querySelector<HTMLButtonElement>("button[aria-expanded]")!;
  const old = pendingResponse();
  await click(edit);
  expect(container.querySelector('[role="status"]')!.textContent).toBe("book.loadingChapter");
  await click(edit);
  expect(request.mock.calls[0][1].signal?.aborted).toBe(true);
  request.mockResolvedValueOnce(Response.json({ title: "1", text: "fresh" }));
  await click(edit);
  const text = container.querySelector("textarea")!;
  typeText(text, "edited");
  const selection = container.querySelectorAll<HTMLInputElement>('li input[type="checkbox"]')[1];
  await click(selection);
  await act(async () => { old({ title: "1", text: "obsolete" }); });
  expect(text.value).toBe("edited");
  const stale = pendingResponse();
  await click(button("book.create"));
  const initial = post(2, "/projects/from-book");
  const id = operationId(new Headers(initial.headers));
  expect(JSON.parse(String(initial.body)).chapters).toEqual([{ index: 1, title: "1", text: "edited" }]);
  request.mockResolvedValueOnce(Response.json({ cancelled: true }));
  await click(button("common.cancel"));
  post(3, `/books/imports/${id}/cancel`);
  expect(initial.signal?.aborted).toBe(true);
  expect(container.textContent).toContain("jobs.state.cancelled");
  expect(selection.checked).toBe(false);
  expect(text.value).toBe("edited");
  const retry = pendingResponse();
  await click(button("book.create"));
  await act(async () => { stale({ project_id: "old" }); });
  expect(onCreated).not.toHaveBeenCalled();
  expect(button("book.create").disabled).toBe(true);
  const latest = post(4, "/projects/from-book");
  expect(operationId(new Headers(latest.headers))).not.toBe(id);
  expect(latest.body).toEqual(initial.body);
  await act(async () => { retry({ project_id: "new" }); });
  expect(onCreated).toHaveBeenCalledExactlyOnceWith("new");
});

it("requires fresh counts for edits both during and after a dry run, flushing before every POST", async () => {
  const flush = vi.fn<() => Promise<void>>().mockResolvedValue(undefined).mockRejectedValueOnce(new Error("flush failed"));
  renderForm("A", flush);
  const title = container.querySelector<HTMLInputElement>('input[aria-label="book.chapterTitle"]')!;
  typeText(title, "edited");
  await click(button("book.rebuild"));
  expect(container.querySelector('[role="alert"]')!.textContent).toBe("flush failed");
  expect(request).not.toHaveBeenCalled();
  expect(title.value).toBe("edited");
  const old = pendingResponse();
  await click(button("book.rebuild"));
  typeText(title, "new");
  await act(async () => { old({ project_id: "A", stats }); });
  expect(button("book.rebuildApply")).toBeUndefined();
  request.mockResolvedValueOnce(Response.json({ project_id: "A", stats }));
  await click(button("book.rebuild"));
  expect(button("book.rebuildApply")).toBeDefined();
  await click(container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')[3]);
  expect(button("book.rebuildApply")).toBeUndefined();
  request.mockResolvedValueOnce(Response.json({ project_id: "A", stats }));
  await click(button("book.rebuild"));
  flush.mockRejectedValueOnce(new Error("save conflict"));
  await click(button("book.rebuildApply"));
  expect(request).toHaveBeenCalledTimes(3);
  expect(container.textContent).toContain("save conflict");
  const finish = pendingResponse();
  const apply = button("book.rebuildApply");
  await act(async () => { apply.click(); apply.click(); });
  expect(flush).toHaveBeenCalledTimes(6);
  expect(request).toHaveBeenCalledTimes(4);
  const starts = [0, 1, 2, 3].map(index => post(index, "/projects/from-book"));
  expect(new Set(starts.map(init => operationId(new Headers(init.headers)))).size).toBe(4);
  expect(new Set(starts.map(init => init.signal)).size).toBe(4);
  const body = JSON.parse(String(starts[2].body));
  expect(body).toEqual({
    summary_only: true, into: "A", dry_run: true, id: book.id, name: book.title, voice: null,
    chapters: [{ index: 1, title: "new" }, { index: 2, title: "2" }], names: ["Ada"], dialogue: true,
  });
  expect(JSON.parse(String(starts[3].body))).toEqual({ ...body, dry_run: false });
  request.mockResolvedValueOnce(Response.json({ error: "committing" }, { status: 409 }));
  await click(button("common.cancel"));
  expect(container.textContent).toContain("committing");
  expect(starts[3].signal?.aborted).toBe(false);
  await act(async () => { finish({ project_id: "A", backup: "copy", stats }); });
  expect(onCreated).toHaveBeenCalledExactlyOnceWith("A");
  expect(container.textContent).not.toContain("jobs.state.cancelled");
});

it.each(["flush", "request"])("invalidates a pending %s on Escape before unmount", async stage => {
  let release!: () => void;
  const gate = new Promise<void>(done => { release = done; });
  renderForm(undefined, stage === "flush" ? () => gate : undefined);
  const finish = pendingResponse();
  await click(button("book.create"));
  act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  expect(onClose).toHaveBeenCalledOnce();
  await act(async () => { release(); finish({ project_id: "late" }); });
  expect(request).toHaveBeenCalledTimes(stage === "flush" ? 0 : 1);
  expect(onCreated).not.toHaveBeenCalled();
});
