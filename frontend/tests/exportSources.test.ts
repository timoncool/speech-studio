import { act, createElement, useState } from "react";
import { Download } from "lucide-react";
import EditorMore from "../src/components/EditorMore";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ExportDialog from "../src/components/speech/ExportDialog";
import { followJob } from "../src/lib/followJob";
import i18n from "../src/lib/i18n";
import { speechApi, type ExportCheck } from "../src/lib/speech";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";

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

const book = project([], { chapters: [
  { id: "one", title: "First", blocks: [block("a", "A", [take(1)]), block("b", "B", [take(2)])] },
  { id: "two", title: "Second", blocks: [block("c", "C", [take(1)])] },
] });
const preview: ExportCheck = { problems: [], sources: [
  { state: "known", model: "first-model", weights_version: "revision-A", reference_id: "ref-1",
    kept: true, restriction: "non_commercial", count: 1 },
  { state: "partial", model: "second-model", weights_version: "revision-B", reference_id: "ref-2",
    engine: "https://example.invalid", kept: false, count: 1 },
  { state: "unknown", kept: false, count: 1 },
] };
const done = vi.fn();
const job = vi.mocked(followJob);
const request = vi.fn(async (url: string, init?: RequestInit) => {
  if (url.endsWith("/export") && init?.method === "POST") return Response.json({ job_id: "job" });
  if (url.includes("/export-check")) return Response.json(preview);
  throw new Error("Unexpected request: " + url);
});
beforeEach(() => {
  job.mockReset();
  done.mockClear();
  request.mockClear();
  vi.stubGlobal("fetch", request);
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function dialog(pid = "p", value = book) {
  return createElement(ExportDialog, { pid, project: value, flush: async () => undefined,
    onChange: vi.fn(), onClose: vi.fn(), onDone: done, onVoiceMissing: vi.fn() });
}
const click = async (element: HTMLElement) => act(async () => element.click());
const selectEpub = (container: HTMLElement) => click([...container.querySelectorAll<HTMLButtonElement>("button[aria-pressed]")]
  .find(b => b.textContent === i18n.t("uxexport.epub"))!);
const run = () => click([...document.querySelectorAll("button")].find(b => b.textContent === "Make the file")!);
const chapter = async () => act(async () => {
  const select = document.querySelector("select")!;
  select.value = "two";
  select.dispatchEvent(new Event("change", { bubbles: true }));
});

it("restores the narrow editor menu trigger after its export item unmounts", async () => {
  function NarrowEditor() {
    const [open, setOpen] = useState(false);
    return createElement("main", null,
      createElement(EditorMore, { items: [
        { icon: Download, label: "Export", narrowOnly: true, act: () => setOpen(true) },
      ] }),
      open && createElement(ExportDialog, { ...dialog().props, onClose: () => setOpen(false) }),
    );
  }
  const { container } = await mount(createElement(NarrowEditor));
  const more = container.querySelector("button")!;
  await click(more);
  const item = container.querySelector<HTMLButtonElement>('[role="menuitem"]')!;
  item.focus();
  expect(document.activeElement).toBe(item);
  await click(item);
  expect(item.isConnected).toBe(false);
  expect(document.activeElement).toBe(container.querySelector('[role="dialog"] button'));
  await act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  expect(container.querySelector('[role="dialog"]')).toBeNull();
  expect(document.activeElement).toBe(more);
});

it("wraps Tab at the modal boundaries and restores the opener after Escape", async () => {
  const opener = document.body.appendChild(document.createElement("button"));
  try {
    opener.focus();
    const close = vi.fn();
    const view = dialog();
    const { container, unmount } = await mount(createElement(ExportDialog, { ...view.props, onClose: close }));
    const first = container.querySelector("button")!;
    const last = [...container.querySelectorAll("summary")].at(-1)!;
    const tab = async (shiftKey: boolean) => {
      const event = new KeyboardEvent("keydown", { key: "Tab", shiftKey, bubbles: true, cancelable: true });
      await act(async () => { document.activeElement!.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
    };
    expect(document.activeElement).toBe(first);
    await tab(true);
    expect(document.activeElement).toBe(last);
    await tab(false);
    expect(document.activeElement).toBe(first);
    request.mockResolvedValueOnce(Response.json({ files: [], dir: "" }));
    await click(last);
    first.focus();
    await tab(true);
    expect(document.activeElement).toBe(last.nextElementSibling);
    await tab(false);
    expect(document.activeElement).toBe(first);
    await act(async () => { first.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
    expect(close).toHaveBeenCalledTimes(1);
    await unmount();
    expect(document.activeElement).toBe(opener);
  } finally {
    opener.remove();
  }
});

it("keeps versions, changed reference, restrictions and retained takes on their own preview rows without fetching metadata", async () => {
  const { container } = await mount(dialog());
  await click(container.querySelector("summary")!);
  const rows = container.querySelectorAll("details li");
  expect(rows).toHaveLength(3);
  for (const text of ["first-model", "revision-A", "ref-1", "Previously approved", "Non-commercial"]) {
    expect(rows[0].textContent).toContain(text);
  }
  for (const text of ["second-model", "revision-B", "ref-2", "Partial information"]) {
    expect(rows[1].textContent).toContain(text);
  }
  expect(rows[1].textContent).not.toContain("Non-commercial");
  expect(rows[2].textContent).toContain("Unknown source");
  expect(container.textContent).toContain("does not grant permission");
  expect(container.querySelector("a")).toBeNull();
  expect(request).toHaveBeenCalledTimes(1);
  expect(request.mock.calls[0][0]).toMatch(/\/projects\/p\/export-check$/);
});

it.each([
  { weights_version: "revision-C" },
  { model: "new-model" },
  { reference_id: "ref-3" },
  { restriction: "attribution" },
  { kept: false },
])("requires a second launch when only source data changes: %j", async change => {
  const { container } = await mount(dialog());
  const sources = preview.sources!.map((row, i) => i === 0 ? { ...row, ...change } : row);
  request.mockResolvedValueOnce(Response.json({ problems: [], sources }));
  await run();
  expect(request).toHaveBeenCalledTimes(2);
  expect(request.mock.calls[1][0]).toMatch(/\/export-check$/);
  expect(job).not.toHaveBeenCalled();
  const details = container.querySelector("details")!;
  expect(details.open).toBe(true);
  expect(document.activeElement).toBe(details.querySelector("summary"));
  expect(details.querySelector("[role=alert]")?.textContent).toContain("Source information changed");
  if ("weights_version" in change) expect(details.textContent).toContain("revision-C");
  if ("restriction" in change) expect(details.textContent).toContain("Attribution required");
  const reordered = sources.map(row => Object.fromEntries(Object.entries(row).reverse()));
  request.mockResolvedValueOnce(Response.json({ problems: [], sources: reordered }));
  job.mockResolvedValueOnce({ file: "updated.wav", duration: 1, sources_file: "updated.sources.json" });
  await run();
  expect(job).toHaveBeenCalledTimes(1);
  expect(container.querySelector('[title="updated.sources.json"]')).not.toBeNull();
});

it("discards late scope checks, clears a deleted chapter and distinguishes an older server", async () => {
  let finish!: (value: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce(Response.json({ problems: [] }));
  const { container, rerender } = await mount(dialog());
  await chapter();
  expect(request.mock.calls[1][0]).toMatch(/export-check\?chapter=two$/);
  await act(async () => finish(Response.json(preview)));
  expect(container.textContent).toContain("does not provide a source preview");
  expect(container.textContent).not.toContain("revision-A");
  await rerender(dialog("p", { ...book, chapters: book.chapters.slice(0, 1) }));
  expect(container.querySelector("[role=alert]")).not.toBeNull();
  expect(container.textContent).not.toContain("source preview");
  expect(request).toHaveBeenCalledTimes(2);
});

it.each(["format", "chapter", "project", "snapshot"])("ignores a completed job after changing %s", async change => {
  let finish!: (value: unknown) => void;
  job.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const { container, rerender } = await mount(dialog());
  await run();
  expect(job).toHaveBeenCalledWith("job", "export", expect.anything());
  if (change === "format") await click(container.querySelectorAll<HTMLButtonElement>("[role=radio]")[1]);
  if (change === "chapter") await chapter();
  if (change === "project") await rerender(dialog("other"));
  if (change === "snapshot") await rerender(dialog("p", { ...book, cast: { narrator: "replacement" } }));
  await act(async () => finish({ file: "old.wav", duration: 1, sources_file: "old.sources.json" }));
  expect(container.querySelector('[title="old.sources.json"]')).toBeNull();
  expect(done).not.toHaveBeenCalled();
});

it.each([
  { format: "wav", output: { file: "a.wav", duration: 1 }, file: "a.sources.json" },
  { format: "wav", output: { file: "a.wav", duration: 2, parts: [{ file: "a.wav", duration: 1 }, { file: "b.wav", duration: 1 }] }, file: "parts.sources.json" },
  { format: "epub", output: { file: "a.epub", manifest: "a.sha256", duration: 1, sync: "word" }, file: "book.sources.json" },
  { format: "wav", output: { files: ["clips/a.wav"] }, file: "clips/clips.sources.json" },
])("saves only the current $file via project actions and surfaces refusal", async ({ format, output, file }) => {
  const { container } = await mount(dialog());
  if (format === "epub") await selectEpub(container);
  if ("files" in output) await click(container.querySelector<HTMLInputElement>('input[type="checkbox"]')!);
  job.mockResolvedValueOnce({ ...output, sources_file: file });
  await run();
  const checks = format === "epub" ? 3 : 2;
  expect(request).toHaveBeenCalledTimes(checks + 1);
  for (const [url] of request.mock.calls.slice(0, checks)) expect(url).toMatch(/\/export-check$/);
  expect(JSON.parse(String(request.mock.calls[checks][1]?.body))).toMatchObject({
    format, ...(format === "wav" && { per_block: "files" in output }),
  });
  expect(container.textContent).not.toContain("revision-A");
  const save = vi.spyOn(speechApi, "saveExportAs").mockRejectedValueOnce(new Error("access refused"));
  const id = "files" in output ? "@export-636c6970732f636c6970732e736f75726365732e6a736f6e" : file;
  const action = container.querySelector<HTMLButtonElement>(`button[title="${id}"]`)!;
  await click(action);
  expect(save).toHaveBeenCalledWith("p", id);
  expect(container.textContent).toContain("access refused");
  const reveal = vi.spyOn(speechApi, "revealExport").mockRejectedValueOnce(new Error("open refused"));
  await click(action.nextElementSibling as HTMLButtonElement);
  expect(reveal).toHaveBeenCalledWith("p", id);
  expect(container.textContent).toContain("open refused");
  expect(request).toHaveBeenCalledTimes(checks + 1);
  if ("files" in output) {
    job.mockRejectedValueOnce(new Error("encoding failed"));
    await run();
    expect(container.textContent).toContain("encoding failed");
    expect(action.isConnected).toBe(false);
    expect(container.textContent).not.toContain("Save source report");
  }
});

it.each([
  { clips: true, name: "Я%20/clips.sources.json", id: "@export-d0af2532302f636c6970732e736f75726365732e6a736f6e" },
  { clips: false, name: "Mix%20Final.sources.json", id: "Mix%20Final.sources.json" },
  { clips: false, name: "@export-2532302f612e736f75726365732e6a736f6e", id: "@export-2532302f612e736f75726365732e6a736f6e" },
  { clips: false, name: "@export-efbfbd2f612e736f75726365732e6a736f6e", id: "@export-efbfbd2f612e736f75726365732e6a736f6e" },
])("transports $name as one export ID without decoding literal percent sequences", async ({ clips, name, id }) => {
  const { container } = await mount(dialog());
  if (clips) await click(container.querySelector<HTMLInputElement>('input[type="checkbox"]')!);
  const audio = clips ? "Я%20/a.wav" : "a.wav";
  job.mockResolvedValueOnce({ ...(clips ? { files: [audio] } : { file: audio, duration: 1 }), sources_file: name });
  await run();
  const save = container.querySelector<HTMLButtonElement>(`button[title="${id}"]`)!;
  request.mockResolvedValueOnce(Response.json({ path: null }))
    .mockResolvedValueOnce(Response.json({ ok: true }))
    .mockResolvedValueOnce(Response.json({ folder: null }));
  await click(save);
  await click(save.nextElementSibling as HTMLButtonElement);
  await click([...container.querySelectorAll("button")].find(b => b.textContent === "Save all 2 files to a folder")!);
  const route = "/projects/p/exports/" + encodeURIComponent(id);
  expect(request.mock.calls.slice(3).map(([url]) => url.slice(url.indexOf("/projects/")))).toEqual([
    route + "/save-as", route + "/reveal", "/projects/p/exports-to-folder",
  ]);
  expect(JSON.parse(String(request.mock.calls[5][1]?.body)).files.sort()).toEqual([audio, id].sort());
});

it.each(["clips", "chapters"])("limits the successful %s retry report to the new part", async mode => {
  const { container } = await mount(dialog());
  const clips = mode === "clips";
  if (clips) {
    await click(container.querySelector<HTMLInputElement>('input[type="checkbox"]')!);
  } else {
    const split = container.querySelector<HTMLOptionElement>('option[value="-1"]')!.closest("select")!;
    await act(async () => {
      split.value = "-1";
      split.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }
  const first = clips ? "Book/first.wav" : "first.wav";
  const second = clips ? "Book (2)/second.wav" : "second.wav";
  const part = { file: second, duration: 2, part_number: 2 };
  const progress = { export_id: "plan", part_total: 2, stage: "speech_export_part" };
  job.mockImplementationOnce(async (_id, _kind, options) => {
    const event = { ...progress, part_index: 1, part: { file: first, duration: 1 } };
    options?.onProgress?.({ type: "progress", ...event });
    throw new Error("second part failed");
  }).mockImplementationOnce(async (_id, _kind, options) => {
    if (!clips) {
      const event = { ...progress, part_index: 2, part };
      options?.onProgress?.({ type: "progress", ...event });
    }
    return clips ? { files: [second], sources_file: "Book (2)/clips.sources.json" }
      : { ...part, parts: [part], sources_file: "second.sources.json" };
  });
  await run();
  expect(container.textContent).toContain("second part failed");
  await click([...container.querySelectorAll("button")].find(b => b.textContent === "Retry part 2")!);
  expect(JSON.parse(String(request.mock.calls[4][1]?.body)).retry).toEqual({ export_id: "plan", part_index: 2 });
  const rows = container.querySelectorAll("ol > li");
  expect(rows).toHaveLength(2);
  expect(rows[0].textContent).toContain(first);
  expect(rows[0].textContent).not.toContain("Save source report");
  expect(rows[1].textContent).toContain(second);
  expect(rows[1].textContent).toContain("Source report for part 2 only");
  const save = [...rows[1].querySelectorAll("button")].find(b => b.textContent === "Save source report")!;
  request.mockResolvedValueOnce(Response.json({ path: null })).mockResolvedValueOnce(Response.json({ folder: null }));
  await click(save);
  expect(request.mock.calls[5][0]).toContain(clips ? "/exports/%40export-" : "/exports/second.sources.json/save-as");
  await click([...container.querySelectorAll("button")].find(b => b.textContent === "Save all 2 files to a folder")!);
  expect(JSON.parse(String(request.mock.calls[6][1]?.body)).files.sort()).toEqual([first, second].sort());
});

it("does not substitute the EPUB checksum for a missing report", async () => {
  const { container } = await mount(dialog());
  await selectEpub(container);
  job.mockResolvedValueOnce({ file: "a.epub", manifest: "a.sha256", duration: 1, sync: "word" });
  await run();
  expect(container.textContent).toContain("No source report");
  expect(container.querySelector('[title="a.sha256"]')).not.toBeNull();
  expect(container.textContent).not.toContain("Save source report");
});

it.each(["C:/secret.sources.json", "../secret.sources.json", "@export-2e2e2f612e736f75726365732e6a736f6e",
  "@export-ff2f612e736f75726365732e6a736f6e", "https://example.invalid/x.sources.json", "",
  "recipe.json", "@export-636c6970732f7265636970652e6a736f6e", ".sources.json"])(
  "refuses invalid report %s without losing audio", async sources_file => {
    const { container } = await mount(dialog());
    job.mockResolvedValueOnce({ file: "ok.wav", duration: 1, sources_file });
    await run();
    expect(container.querySelector("[role=alert]")?.textContent).toContain("Invalid source report");
    expect(container.textContent).not.toContain("Save source report");
    expect(container.querySelector('[title="ok.wav"]')).not.toBeNull();
    expect(container.textContent).not.toContain("Save all 2 files");
    expect(request).toHaveBeenCalledTimes(3);
  },
);
