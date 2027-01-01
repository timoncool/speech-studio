import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ExportDialog from "../src/components/speech/ExportDialog";
import { speechApi } from "../src/lib/speech";
import { followJob } from "../src/lib/followJob";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";
import i18n from "../src/lib/i18n";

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

it("moves focus from the silent selection to the project switch without starting any work", async () => {
  const pack = vi.spyOn(speechApi, "pack").mockResolvedValue({ file: "draft.speechproj", bytes: 400 });
  const { container, button, run, skip } = await screen(0);
  expect(skip()).toBeNull();
  expect(run()).toBeUndefined();
  expect(container.querySelectorAll('[role="alert"]')).toHaveLength(1);
  expect(container.querySelector('[role="alert"]')!.textContent).toContain("Voiced: 0 of 3");
  const shortcut = button("Save an editable project without audio")!;
  expect(shortcut.type).toBe("button");
  expect(shortcut.disabled).toBe(false);
  shortcut.focus();
  expect(document.activeElement).toBe(shortcut);
  await click(shortcut);
  expect(document.activeElement).toBe(button("Project file"));
  expect(document.activeElement!.getAttribute("aria-pressed")).toBe("true");
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(container.textContent).toContain("By default: text and settings.");
  expect(run()).toBeUndefined();
  expect(pack).not.toHaveBeenCalled();
  const audio = () => container.querySelector<HTMLInputElement>('[name="publicAudio"]')!;
  expect(audio().checked).toBe(false);
  await click(button(i18n.t("personalCopy.title"))!);
  for (const name of ["notes", "samples", "transcripts"]) {
    const input = container.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
    expect(input.type).toBe("checkbox");
    expect(input.checked).toBe(false);
    expect(input.closest("fieldset")?.disabled).toBe(true);
    expect(input.closest("legend")).toBeNull();
  }
  expect(button("Make the project file")).toBeUndefined();
  await click(button(i18n.t("personalCopy.portable"))!);
  await click(button("Make the project file")!);
  expect(pack).toHaveBeenCalledExactlyOnceWith("draft", false, 7);
  expect(repair).not.toHaveBeenCalled();
  expect(speechApi.exportCheck).toHaveBeenCalledTimes(1);
  expect(speechApi.export).not.toHaveBeenCalled();
});

it("resets 1/3 consent on format and range changes and keeps the selected format", async () => {
  const { container, button, skip, run, select } = await screen(1);
  expect(container.textContent).toContain("Voiced: 1 of 3");
  expect(button("Save an editable project without audio")).toBeUndefined();
  await click(skip()!);
  await click(button("mp3")!);
  expect(skip()!.checked).toBe(false);
  expect(run()).toBeUndefined();
  await click(skip()!);
  expect(run()!.getAttribute("aria-label")).toBe("Make the file · MP3");
  await click(button("Range")!);
  await select('[name="first"]', "a");
  await select('[name="last"]', "c");
  expect(skip()!.checked).toBe(false);
  await click(skip()!);
  vi.mocked(speechApi.exportCheck).mockResolvedValue(missing("b"));
  await select('[name="last"]', "b");
  expect(skip()!.checked).toBe(false);
  expect(run()).toBeUndefined();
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
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(run()!.getAttribute("aria-label")).toBe("Make the file · WAV");
  expect(skip()).toBeNull();
  expect(container.querySelector('input[name="export_name"]')!.closest("details")!.open).toBe(false);
  await click(run()!);
  expect(vi.mocked(speechApi.export).mock.calls[0][9]).toBe(false);
  for (const file of ["draft.wav", "draft.srt"]) {
    expect(container.querySelector(`button[title="${file}"]`)).not.toBeNull();
  }
});

it("names M4B and EPUB separately and launches the book rather than the last audio format", async () => {
  const { button, run } = await screen(3, true);
  await click(button("m4b")!);
  expect(run()!.getAttribute("aria-label")).toBe("Make the file · M4B");
  await click(button("EPUB book")!);
  expect(run()!.getAttribute("aria-label")).toBe("Make the file · EPUB");
  vi.mocked(followJob).mockResolvedValueOnce({ file: "draft.epub", manifest: "draft.sha256", duration: 3, sync: "word" });
  await click(run()!);
  expect(speechApi.export).toHaveBeenCalledExactlyOnceWith("draft", "epub", undefined, false, 0, false);
});
