import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ExportDialog from "../src/components/speech/ExportDialog";
import { api, JobCancelledError } from "../src/lib/api";
import { followJob } from "../src/lib/followJob";
import type { SpeechProject } from "../src/lib/speech";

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

const project = {
  settings: { loudness: "acx" },
  chapters: [{ id: "c", title: "Intro", blocks: [
    { id: "a &+", text: "Alpha" }, { id: "b", hidden: true }, { id: "c", text: "Middle" }, { id: "d", text: "Delta" },
  ] }],
} as unknown as SpeechProject;
let root: Root;
let host: HTMLElement;
const request = vi.fn<(url: string, init?: RequestInit) => Promise<Response>>();
const posts = () => request.mock.calls.filter(([url]) => url.endsWith("/export")).map(([, init]) => JSON.parse(String(init?.body)));
const button = (label: string) => [...host.querySelectorAll("button")].find(b => b.textContent === label)!;
const click = async (label: string) => { await act(async () => button(label).click()); };
const render = async (book = project, pid = "book") => {
  await act(async () => root.render(createElement(ExportDialog, {
    pid, project: book, flush: async () => {}, onClose: vi.fn(), onDone: vi.fn(), onVoiceMissing: vi.fn(), onChange: vi.fn(),
  })));
};
async function input(selector: string, value: string) {
  const field = host.querySelector<HTMLInputElement | HTMLSelectElement>(selector)!;
  await act(async () => {
    if (field instanceof HTMLInputElement) {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    } else {
      field.value = value;
      field.dispatchEvent(new Event("change", { bubbles: true }));
    }
  });
}
beforeEach(async () => {
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(followJob).mockReset();
  request.mockReset().mockImplementation(async url => Response.json(url.endsWith("/export") ? { job_id: "job" } : { problems: [] }));
  vi.stubGlobal("fetch", request);
  await render();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("preserves original block numbers and IDs across filtering, ignores reversed checks and refuses a lost ID", async () => {
  await click("Blocks");
  expect(button("Make the file")).toBeUndefined();
  let resolve!: (r: Response) => void;
  request.mockImplementationOnce(() => new Promise(r => { resolve = r; }));
  await act(async () => host.querySelector<HTMLInputElement>('input[value="d"]')!.click());
  await input('[type="search"]', "Alpha");
  await act(async () => host.querySelector<HTMLInputElement>('input[value="a &+"]')!.click());
  await act(async () => resolve(Response.json({ problems: [{ block: "c", state: "modified" }] })));
  const scope = { kind: "blocks", ids: ["a &+", "d"] };
  expect(request.mock.calls.at(-1)![0]).toContain("?scope=" + encodeURIComponent(JSON.stringify(scope)));
  await input('[type="search"]', "");
  expect(host.textContent).toContain("Intro · 4");
  expect(host.querySelector<HTMLInputElement>('input[value="d"]')!.checked).toBe(true);
  vi.mocked(followJob).mockResolvedValueOnce({ file: "legacy.mp3", duration: 3 });
  await click("Make the file");
  expect(posts()).toEqual([{ format: "mp3", scope, per_block: false }]);
  expect(host.textContent).toContain("legacy.mp3");
  const chapter = project.chapters[0];
  await render({ ...project, chapters: [{ ...chapter, blocks: chapter.blocks.slice(0, 3) }] });
  expect(host.textContent).toContain("outdated");
  expect(button("Make the file")).toBeUndefined();
  expect(posts()).toHaveLength(1);
});

it("checks inclusive endpoints and sends run-specific names only for a safe folder", async () => {
  await click("Range");
  await input('[name="first"]', "d");
  await input('[name="last"]', "c");
  expect(button("Make the file")).toBeUndefined();
  await input('[name="first"]', "a &+");
  const scope = { kind: "range", first: "a &+", last: "c" };
  expect(request.mock.calls.at(-1)![0]).toContain("?scope=" + encodeURIComponent(JSON.stringify(scope)));
  for (const path of ["../bad", "C:/bad", "set/CON.wav"]) {
    await input('[name="subfolder"]', path);
    expect(button("Make the file").disabled).toBe(true);
  }
  await input('[name="subfolder"]', "Set/A");
  await input('[name="template"]', "{n3}");
  vi.mocked(followJob).mockResolvedValueOnce({ file: "001.mp3", duration: 5 });
  await click("Make the file");
  expect(posts()).toEqual([{ format: "mp3", per_block: false, scope, template: "{n3}", subfolder: "Set/A" }]);
});

it.each([false, true])("keeps published parts and retries only the missing index (stop: %s)", async stop => {
  const custom = host.querySelector<HTMLInputElement>('[name="customFolder"]')!;
  await act(async () => { custom.closest("details")!.open = true; custom.click(); });
  expect(host.querySelector('[name="subfolder"]')).not.toBeNull();
  await input('select:has(option[value="-1"])', "-1");
  const cancel = vi.spyOn(api, "cancelJob").mockResolvedValue({ id: "job", status: "cancelling" });
  let fail!: (e: Error) => void;
  vi.mocked(followJob).mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }));
  await click("Make the file");
  const emit = vi.mocked(followJob).mock.calls[0][2]!.onProgress!;
  const export_id = "a".repeat(64);
  const part = { file: "one.mp3", duration: 61, acx: { passed: true, checks: [] }, table: "one.csv" };
  const event = { type: "progress", stage: "speech_export_part", export_id, part_index: 1, part_total: 2, part } as const;
  act(() => { emit(event); emit(event); });
  expect(host.querySelectorAll("ol li")).toHaveLength(1);
  expect(host.textContent).toContain("1:01");
  expect(host.querySelector('[title="one.csv"]')).not.toBeNull();
  if (stop) await click("Stop export");
  expect(cancel).toHaveBeenCalledTimes(stop ? 1 : 0);
  await act(async () => fail(stop ? new JobCancelledError() : new Error("codec failed")));
  expect(host.textContent).toContain(stop ? "Export stopped" : "codec failed");
  expect(host.textContent).toContain("one.mp3");
  const second = { file: "two.mp3", duration: 2, acx: { passed: false, checks: [] } };
  vi.mocked(followJob).mockResolvedValueOnce({ ...second, parts: [second], export_id });
  await click("Retry part 2");
  const original = { format: "mp3", scope: { kind: "project" }, per_block: false, per_chapter: true };
  expect(posts()).toEqual([original, { ...original, retry: { export_id, part_index: 2 } }]);
  expect(host.querySelectorAll("ol > li")[0].textContent).toContain("meets ACX");
  expect(host.querySelectorAll("ol > li")[1].textContent).toContain("does not meet ACX");
  expect(request.mock.calls.every(([url]) => url.includes("export-check") || url.endsWith("/export"))).toBe(true);
  await render(project, "other");
  act(() => emit(event));
  expect(host.textContent).not.toContain("one.mp3");
});
