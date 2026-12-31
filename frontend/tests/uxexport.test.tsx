import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ExportDialog from "../src/components/speech/ExportDialog";
import { speechApi } from "../src/lib/speech";
import { followJob } from "../src/lib/followJob";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
vi.mock("../src/lib/api", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/api")>(), projectRev: () => 7,
}));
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

const repair = vi.fn();
const missing = (...ids: string[]) => ({ problems: ids.map(block => ({ block, state: "missing" as const })) });
const click = async (element: HTMLElement) => act(async () => { element.click(); });
async function screen(count: number, chapters = false) {
  const blocks = ["a", "b", "c"].map((id, i) => block(id, id, i < count ? [take(1)] : []));
  const draft = project(blocks);
  if (chapters) draft.chapters.push({ id: "next", title: "Next", blocks: [block("d", "Last")] });
  vi.mocked(speechApi.exportCheck).mockResolvedValue(missing(...blocks.slice(count).map(b => b.id)));
  const { container } = await mount(<ExportDialog pid="draft" project={draft} flush={async () => {}}
    onChange={vi.fn()} onDone={vi.fn()} onClose={vi.fn()} onVoiceMissing={repair} />);
  const button = (label: string) => [...container.querySelectorAll("button")].find(b => b.textContent === label);
  const skip = () => container.querySelector<HTMLInputElement>('[name="skipUnvoiced"]');
  const run = () => button("Make the file");
  async function select(selector: string, value: string) {
    const field = container.querySelector<HTMLSelectElement>(selector)!;
    await act(async () => {
      field.value = value;
      field.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }
  return { container, button, skip, run, select };
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.spyOn(speechApi, "exportCheck");
  vi.spyOn(speechApi, "export").mockResolvedValue({ job_id: "job" });
  vi.mocked(followJob).mockResolvedValue({ file: "draft.wav", duration: 3, subtitles: "draft.srt" });
});
afterEach(() => { vi.restoreAllMocks(); });

it("offers repair but no all-silent export, and transfers the text without audio", async () => {
  const { container, button, skip, run } = await screen(0);
  expect(container.textContent).toContain("Voiced: 0 of 3");
  expect(container.textContent).not.toContain("Whole book");
  expect(button("EPUB book")).toBeUndefined();
  expect(skip()).toBeNull();
  expect(run()).toBeUndefined();
  await click(button("Voice the missing")!);
  expect(repair).toHaveBeenCalledWith(["a", "b", "c"]);
  vi.spyOn(speechApi, "pack").mockResolvedValue({ file: "draft.speechproj", bytes: 400 });
  await click(button("Project file")!);
  expect(container.querySelector<HTMLInputElement>('[name="publicAudio"]')!.checked).toBe(false);
  await click(button("Make the project file")!);
  expect(speechApi.pack).toHaveBeenCalledWith("draft", false, 7);
  expect(container.querySelector('[title="draft.speechproj"]')).not.toBeNull();
  expect(speechApi.exportCheck).toHaveBeenCalledTimes(1);
  expect(speechApi.export).not.toHaveBeenCalled();
});

it("requires fresh consent after a format change and rechecks actual readiness on launch", async () => {
  const { container, button, skip, run } = await screen(2);
  expect(container.textContent).toContain("Voiced: 2 of 3");
  expect(skip()!.closest("label")!.textContent).toContain("1 unvoiced");
  expect(run()).toBeUndefined();
  await click(skip()!);
  await click(button("mp3")!);
  expect(skip()!.checked).toBe(false);
  expect(run()).toBeUndefined();
  await click(skip()!);
  vi.mocked(speechApi.exportCheck).mockResolvedValueOnce(missing("a", "b", "c"));
  await click(run()!);
  expect(skip()).toBeNull();
  expect(run()).toBeUndefined();
  expect(speechApi.export).not.toHaveBeenCalled();
});

it("counts just the selected blocks and inclusive range, never the rest of the project", async () => {
  const { container, button, skip, select, run } = await screen(2);
  await click(skip()!);
  await click(button("Blocks")!);
  await click(container.querySelector<HTMLInputElement>('input[value="c"]')!);
  expect(container.textContent).toContain("Voiced: 0 of 1");
  expect(skip()).toBeNull();
  expect(run()).toBeUndefined();
  await click(button("Range")!);
  await select('[name="first"]', "a");
  await select('[name="last"]', "c");
  expect(skip()!.checked).toBe(false);
  await click(skip()!);
  await select('[name="first"]', "b");
  expect(skip()!.checked).toBe(false);
  await click(skip()!);
  await click(run()!);
  const args = vi.mocked(speechApi.export).mock.calls[0];
  expect(args[2]).toEqual({ kind: "range", first: "b", last: "c" });
  expect(args[9]).toBe(true);
});

it("does not carry consent across chapters or into EPUB", async () => {
  const { button, skip, select, run, container } = await screen(2, true);
  await click(skip()!);
  vi.mocked(speechApi.exportCheck).mockResolvedValue(missing("d"));
  await select("select", "next");
  expect(skip()).toBeNull();
  expect(run()).toBeUndefined();
  vi.mocked(speechApi.exportCheck).mockResolvedValue(missing("c"));
  await select("select", "c");
  expect(skip()!.checked).toBe(false);
  await click(skip()!);
  await click(button("EPUB book")!);
  expect(container.querySelector('[role="radiogroup"]')).toBeNull();
  expect(skip()).toBeNull();
  expect(run()).toBeUndefined();
  await click(button("Audio")!);
  expect(skip()!.checked).toBe(false);
});

it("exports complete audio without exceptions and exposes audio and subtitle actions", async () => {
  const { container, skip, run } = await screen(3);
  expect(container.textContent).toContain("Voiced: 3 of 3");
  expect(skip()).toBeNull();
  expect(container.querySelector('input[name="export_name"]')!.closest("details")!.open).toBe(false);
  await click(run()!);
  expect(vi.mocked(speechApi.export).mock.calls[0][9]).toBe(false);
  for (const file of ["draft.wav", "draft.srt"]) {
    expect(container.querySelector(`button[title="${file}"]`)).not.toBeNull();
  }
});
