import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ExportDialog from "../src/components/speech/ExportDialog";
import { followJob } from "../src/lib/followJob";
import { speechApi, type SpeechProject } from "../src/lib/speech";

vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
vi.mock("../src/lib/i18n", async () => {
  const { createInstance } = await import("i18next");
  const { initReactI18next } = await import("react-i18next");
  const { bundles } = await import("../src/locales/additions");
  const instance = createInstance();
  await instance.use(initReactI18next).init({
    lng: "en", resources: { en: { t: bundles.en } }, defaultNS: "t", interpolation: { escapeValue: false },
  });
  return { default: instance, DUB_LANGS: [] };
});

let container: HTMLDivElement;
let root: Root;
const flush = vi.fn<() => Promise<void>>();
const done = vi.fn();
const closeDialog = vi.fn();
const voiceMissing = vi.fn();
const request = vi.fn<(url: string, init?: RequestInit) => Promise<Response>>();
const response = (body: unknown) => new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });

beforeEach(() => {
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  flush.mockReset().mockResolvedValue(undefined);
  done.mockReset();
  closeDialog.mockReset();
  voiceMissing.mockReset();
  vi.mocked(followJob).mockReset();
  request.mockReset().mockImplementation(async (url) =>
    response(url.endsWith("/export") ? { job_id: "job" } : { problems: [] }));
  vi.stubGlobal("fetch", request);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function mount(project: SpeechProject) {
  await act(async () => {
    root.render(createElement(ExportDialog, {
      pid: "book", project, flush, onClose: closeDialog, onDone: done, onVoiceMissing: voiceMissing, onChange: vi.fn(),
    }));
  });
}

const buttons = () => [...container.querySelectorAll("button")];
const runButton = () => buttons().find((button) => button.textContent === "Make the file");
const exceptionCheckbox = () => container.querySelector<HTMLInputElement>('[role="alert"] input[type="checkbox"]');
const click = async (button: HTMLElement) => { await act(async () => button.click()); };
const scope = () => container.querySelector("select")!;
async function select(value: string, element = scope()) {
  await act(async () => {
    element.value = value;
    element.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

const second = "two +/&?";
const book = {
  settings: { loudness: "off" },
  chapters: ["first", second].map((id) => ({ id, title: "Intro", blocks: [{ id }] })),
} as SpeechProject;
const checked = (state: string) => response({ problems: [{ block: "first", state }] });
const ready = () => response({ problems: [] });
const posts = () => request.mock.calls.filter(([, init]) => init?.method === "POST").map(([, init]) => JSON.parse(String(init?.body)));

it("checks and posts the same original chapter, preserving the book split but not skip permission", async () => {
  request.mockResolvedValueOnce(checked("pending"));
  await mount(book);
  expect(request.mock.calls[0][0]).toMatch(/\/projects\/book\/export-check$/);
  expect([...scope().options].map((o) => o.textContent)).toEqual(["Whole book", "Chapter 1: Intro", "Chapter 2: Intro"]);
  expect(runButton()).toBeUndefined();
  await click(exceptionCheckbox()!);
  const split = () => container.querySelector<HTMLOptionElement>('option[value="-1"]')!.parentElement as HTMLSelectElement;
  await select("-1", split());
  await select(second);
  expect(request.mock.calls[1][0]).toMatch(/\/export-check\?chapter=two%20%2B%2F%26%3F$/);
  expect(split().value).toBe("0");
  expect(split().querySelector<HTMLOptionElement>('option[value="-1"]')!.disabled).toBe(true);
  expect(container.textContent).not.toContain("Voice the missing");
  vi.mocked(followJob).mockResolvedValueOnce({ file: "02 Intro.wav", duration: 1, table: "02 Intro.csv" });
  await click(runButton()!);
  expect(posts()).toEqual([{ format: "wav", chapter: second, per_block: false }]);
  expect(done).toHaveBeenCalledWith("02 Intro.wav");
  await select("");
  expect(split().value).toBe("-1");
  expect(container.textContent).not.toContain("02 Intro");
  expect(container.querySelector("[title='02 Intro.csv']")).toBeNull();
  vi.mocked(followJob).mockResolvedValueOnce({ file: "Book.wav", duration: 4 });
  await click(runButton()!);
  expect(posts()[1]).toEqual({ format: "wav", per_block: false, per_chapter: true });
});

it("ignores reversed checks, a disappeared chapter, empty books and a closed dialog", async () => {
  let resolve!: (r: Response) => void;
  request.mockReturnValueOnce(new Promise<Response>((accept) => { resolve = accept; }));
  await mount(book);
  await select(second);
  await act(async () => resolve(checked("missing")));
  expect(runButton()).toBeDefined();
  request.mockReturnValueOnce(new Promise<Response>((accept) => { resolve = accept; }));
  await select("first");
  expect(runButton()).toBeUndefined();
  await mount({ ...book, chapters: [book.chapters[1]] });
  await act(async () => resolve(ready()));
  expect(runButton()).toBeUndefined();
  expect(container.textContent).toContain("no longer exists");
  await mount({ ...book, chapters: [] });
  await select("");
  expect(runButton()).toBeUndefined();
  request.mockReturnValueOnce(new Promise<Response>((accept) => { resolve = accept; }));
  await mount(book);
  await act(async () => root.render(null));
  request.mockResolvedValueOnce(checked("duration"));
  await mount(book);
  await act(async () => resolve(ready()));
  expect(scope().value).toBe("");
  expect(container.textContent).toContain("Allow the duration mismatch");
  expect(runButton()).toBeUndefined();
  expect(posts()).toHaveLength(0);
});

it("blocks a whole-book dictionary problem returned with HTTP success until retry", async () => {
  request.mockResolvedValueOnce(response({ problems: [{ state: "dictionary_error", detail: "dictionary.json: malformed" }] }));
  await mount(book);
  expect(container.textContent).toContain("dictionary.json: malformed");
  expect(exceptionCheckbox()).toBeNull();
  expect(runButton()).toBeUndefined();
  await click(buttons().find((button) => button.textContent === "Save and check again")!);
  expect(container.textContent).not.toContain("dictionary.json: malformed");
  expect(runButton()).toBeDefined();
  expect(posts()).toHaveLength(0);
});

it("never offers to skip or replace an inaccessible take, even alongside a missing take", async () => {
  const refused = () => new Response(JSON.stringify({ error: "bad_request", detail: "second.wav: access denied" }), {
    status: 400, headers: { "Content-Type": "application/json" },
  });
  request.mockResolvedValueOnce(refused()).mockResolvedValueOnce(checked("missing")).mockResolvedValueOnce(refused());
  await mount(book);
  expect(container.textContent).toContain("second.wav: access denied");
  expect(exceptionCheckbox()).toBeNull();
  expect(container.textContent).not.toContain("Voice the missing");
  expect(runButton()).toBeUndefined();
  await click(buttons().find((button) => button.textContent === "Save and check again")!);
  expect(exceptionCheckbox()).not.toBeNull();
  await click(exceptionCheckbox()!);
  await click(runButton()!);
  expect(container.textContent).toContain("second.wav: access denied");
  expect(exceptionCheckbox()).toBeNull();
  expect(runButton()).toBeUndefined();
  await select("first");
  expect(runButton()).toBeDefined();
  expect(posts()).toHaveLength(0);
});

it("blocks modified takes, a rejected check and flush, and clears a duration exception", async () => {
  request.mockResolvedValueOnce(checked("modified")).mockRejectedValueOnce(new Error("check rejected"))
    .mockResolvedValueOnce(checked("duration"));
  await mount(book);
  expect(runButton()).toBeUndefined();
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("file changed after voicing");
  expect(exceptionCheckbox()).toBeNull();
  await click(buttons().find((button) => button.textContent === "Voice the missing")!);
  expect(voiceMissing).toHaveBeenCalledWith(["first"]);
  expect(posts()).toHaveLength(0);
  await select("first");
  expect(container.textContent).toContain("check rejected");
  expect(runButton()).toBeUndefined();
  await select(second);
  expect(container.textContent).not.toContain("check rejected");
  await click(exceptionCheckbox()!);
  flush.mockRejectedValueOnce(new Error("save rejected"));
  await click(runButton()!);
  expect(container.textContent).toContain("save rejected");
  expect(posts()).toHaveLength(0);
  request.mockResolvedValueOnce(checked("duration"));
  await select("");
  expect(container.textContent).not.toContain("save rejected");
  expect(runButton()).toBeUndefined();
  expect(exceptionCheckbox()!.checked).toBe(false);
});

it("invalidates a pending save and rechecks an updated project with the same chapter IDs", async () => {
  let finish!: () => void;
  await mount(book);
  await select(second);
  flush.mockReturnValueOnce(new Promise<void>((accept) => { finish = accept; }));
  await click(runButton()!);
  request.mockResolvedValueOnce(response({ problems: [{ block: second, state: "missing" }] }));
  await mount({ ...book, status: { [second]: { state: "ready", key: "new recording" } } });
  await act(async () => finish());
  expect(scope().value).toBe(second);
  expect(container.textContent).toContain("Voice the missing");
  expect(runButton()).toBeUndefined();
  expect(posts()).toHaveLength(0);
});

it.each(["flush", "GET"] as const)("releases a stale final %s without unlocking the next operation", async (stage) => {
  await mount(book);
  await select("first");
  let settle!: () => void;
  if (stage === "flush") {
    flush.mockReturnValueOnce(new Promise<void>((resolve) => { settle = resolve; }));
  } else {
    request.mockReturnValueOnce(new Promise<Response>((_, reject) => {
      settle = () => reject(new Error("obsolete request"));
    }));
  }
  await click(runButton()!);
  expect(runButton()!.disabled).toBe(true);
  await select(second);
  expect(runButton()!.disabled).toBe(false);
  const close = buttons()[0];
  expect(close.disabled).toBe(false);
  const escape = () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  escape();
  expect(closeDialog).toHaveBeenCalledTimes(1);

  let finish!: (output: unknown) => void;
  vi.mocked(followJob).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(runButton()!);
  expect(posts()).toEqual([{ chapter: second, format: "wav", per_block: false }]);
  await act(async () => settle());
  expect(container.textContent).not.toContain("obsolete request");
  expect(runButton()!.disabled).toBe(true);
  expect(close.disabled).toBe(true);
  escape();
  expect(closeDialog).toHaveBeenCalledTimes(1);
  await click(runButton()!);
  expect(posts()).toHaveLength(1);
  await act(async () => finish({ file: "second.wav", duration: 2 }));
  expect(done).toHaveBeenCalledWith("second.wav");
});

it("ignores an obsolete successful final GET while the new chapter is still checking", async () => {
  await mount(book);
  await select("first");
  let old!: (value: Response) => void;
  let current!: (value: Response) => void;
  request.mockReturnValueOnce(new Promise<Response>((resolve) => { old = resolve; }));
  await click(runButton()!);
  await select(second);
  request.mockReturnValueOnce(new Promise<Response>((resolve) => { current = resolve; }));
  await click(runButton()!);
  await act(async () => old(ready()));
  expect(runButton()!.disabled).toBe(true);
  expect(posts()).toHaveLength(0);
  vi.mocked(followJob).mockResolvedValueOnce({ file: "second.wav", duration: 2 });
  await act(async () => current(ready()));
  expect(posts()).toEqual([{ chapter: second, format: "wav", per_block: false }]);
  expect(done).toHaveBeenCalledWith("second.wav");
});

it("flushes the active take before checking and rejects changed exceptions after the final save", async () => {
  let saved!: () => void;
  flush.mockReturnValueOnce(new Promise<void>((accept) => { saved = accept; }));
  request.mockResolvedValueOnce(checked("duration")).mockResolvedValueOnce(checked("missing"));
  const draft = structuredClone(book);
  draft.chapters[0].blocks[0].active = 2;
  await mount(draft);
  expect(request).not.toHaveBeenCalled();
  expect(runButton()).toBeUndefined();
  await act(async () => saved());
  expect(request).toHaveBeenCalledTimes(1);
  expect(container.textContent).toContain("Allow the duration mismatch");
  await click(exceptionCheckbox()!);
  await click(runButton()!);
  expect(flush).toHaveBeenCalledTimes(2);
  expect(request).toHaveBeenCalledTimes(2);
  expect(request.mock.calls[1][0]).toBe(request.mock.calls[0][0]);
  expect(exceptionCheckbox()!.checked).toBe(false);
  expect(runButton()).toBeUndefined();
  expect(posts()).toHaveLength(0);
  await click(exceptionCheckbox()!);
  request.mockRejectedValueOnce(new Error("recheck failed"));
  await click(runButton()!);
  expect(container.textContent).toContain("recheck failed");
  expect(posts()).toHaveLength(0);
});

it("does not check an unsaved take after a failed initial flush", async () => {
  flush.mockRejectedValueOnce(new Error("unsaved take"));
  await mount(book);
  expect(container.textContent).toContain("unsaved take");
  expect(request).not.toHaveBeenCalled();
  expect(runButton()).toBeUndefined();
});

it("lets the user repair both naming templates after save validation fails, then rechecks the same chapter", async () => {
  let draft = structuredClone(book);
  draft.settings.export_name = "{unknown}";
  draft.settings.clip_name = "{wrong}";
  flush.mockImplementation(async () => {
    if (draft.settings.export_name === "{unknown}" || draft.settings.clip_name === "{wrong}") {
      throw new Error("invalid template");
    }
  });
  const render = () => root.render(createElement(ExportDialog, {
    pid: "book", project: draft, flush, onClose: vi.fn(), onDone: done, onVoiceMissing: voiceMissing,
    onChange: (edit) => { draft = edit(draft); render(); },
  }));
  await act(async () => render());
  await select(second);
  expect(container.textContent).toContain("invalid template");
  const retry = () => buttons().find((button) => button.textContent === "Save and check again")!;
  const repair = async (setting: string) => {
    const input = container.querySelector<HTMLInputElement>(`input[name="${setting}"]`)!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "{n}");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(runButton()).toBeUndefined();
    expect(request).not.toHaveBeenCalled();
  };
  await repair("export_name");
  await click(retry());
  expect(container.textContent).toContain("invalid template");
  await repair("clip_name");
  await click(retry());
  expect(draft.settings).toMatchObject({ export_name: "{n}", clip_name: "{n}" });
  expect(request).toHaveBeenCalledTimes(1);
  expect(request.mock.calls[0][0]).toMatch(/\/export-check\?chapter=two%20%2B%2F%26%3F$/);
  expect(posts()).toHaveLength(0);
  expect(container.textContent).not.toContain("invalid template");
  expect(runButton()).toBeDefined();
});

it("reports the completed export's skipped count separately from the preflight permission", async () => {
  request.mockResolvedValueOnce(checked("pending")).mockResolvedValueOnce(checked("pending"));
  vi.mocked(followJob).mockResolvedValueOnce({ file: "Book.wav", duration: 3, skipped: 2 });
  await mount({ ...book, chapters: [...book.chapters, { id: "third", title: "Last", blocks: [{ ...book.chapters[0].blocks[0], id: "last" }] }] });
  await click(exceptionCheckbox()!);
  expect(container.textContent).not.toContain("Blocks skipped during export");
  await click(runButton()!);
  expect(posts()[0].allow_unvoiced).toBe(true);
  expect(container.textContent).toContain("Export without the 1 unvoiced blocks");
  expect(container.textContent).toContain("Blocks skipped during export: 2");
  await select(second);
  expect(container.textContent).not.toContain("Blocks skipped during export");
});

it("discards stale job results and remounts real desktop actions even for the same filename", async () => {
  let finish!: (r: unknown) => void;
  vi.mocked(followJob).mockReturnValueOnce(new Promise((accept) => { finish = accept; }))
    .mockResolvedValueOnce({ file: "Intro.wav", duration: 2, table: "first.csv" })
    .mockResolvedValueOnce({ file: "Intro.wav", duration: 3, table: "second.csv" });
  let saved!: (r: { path: string }) => void;
  let failed!: (e: Error) => void;
  const save = vi.spyOn(speechApi, "saveExportAs")
    .mockReturnValueOnce(new Promise((accept) => { saved = accept; })).mockResolvedValue({ path: "current path" });
  const reveal = vi.spyOn(speechApi, "revealExport")
    .mockReturnValueOnce(new Promise((_, reject) => { failed = reject; })).mockResolvedValue({ ok: true });
  await mount(book);
  await click(runButton()!);
  await click(buttons().find((button) => button.textContent === "mp3")!);
  expect(runButton()!.disabled).toBe(true);
  await click(runButton()!);
  await select("first");
  expect(runButton()!.disabled).toBe(true);
  expect(posts()).toHaveLength(1);
  await act(async () => finish({ file: "stale.wav", duration: 4 }));
  expect(container.textContent).not.toContain("stale.wav");
  expect(done).not.toHaveBeenCalled();
  await click(buttons().find((button) => button.textContent === "wav")!);
  expect(runButton()!.disabled).toBe(false);
  await click(runButton()!);
  const audio = () => container.querySelector<HTMLButtonElement>('button[title="Intro.wav"]')!;
  await click(audio());
  await click(audio().nextElementSibling as HTMLButtonElement);
  await select(second);
  await click(runButton()!);
  await act(async () => {
    saved({ path: "old path" });
    failed(new Error("old error"));
  });
  expect(container.textContent).not.toMatch(/old path|old error|stale.wav/);
  expect(container.querySelector('[title="first.csv"]')).toBeNull();
  await click(audio());
  await click(container.querySelector<HTMLButtonElement>('[title="second.csv"]')!.nextElementSibling as HTMLButtonElement);
  expect(save).toHaveBeenLastCalledWith("book", "Intro.wav");
  expect(reveal).toHaveBeenLastCalledWith("book", "second.csv");
  expect(container.textContent).toContain("current path");
  expect(posts()).toHaveLength(3);
  expect(done).toHaveBeenCalledTimes(2);
});
