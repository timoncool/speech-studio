import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectsHome from "../src/components/speech/ProjectsHome";
import { speechApi } from "../src/lib/speech";
import { api } from "../src/lib/api";
import { followJob } from "../src/lib/followJob";
import { askCloud, CLOUD_ENGINE_NAMES } from "../src/lib/cloudConsent";

vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
vi.mock("../src/components/ShareMenu", () => ({ default: () => null }));

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [], isCloudEngine: () => false, subscribeEngines: () => () => {}, refreshEngines: vi.fn() }));
vi.mock("../src/lib/api", () => ({ api: { watchJob: vi.fn() }, ApiError: class extends Error {}, useSpeechChoice: () => ({ engine: "local", blocked: false, data: {}, choose: () => true, supported: () => true }) }));
vi.mock("../src/lib/cloudConsent", () => ({ askCloud: vi.fn(), CLOUD_ENGINE_NAMES: {} }));
vi.mock("../src/lib/useRecentProjects", () => ({ useRecentProjects: () => ({ projects: [], loadError: null, load: vi.fn(), removed: vi.fn() }) }));
vi.mock("../src/lib/bookOperation", () => ({ useBookPreview: () => ({ start: vi.fn(), cancel: vi.fn(), phase: null, error: null }) }));
vi.mock("../src/components/FieldDictation", () => ({ default: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({
  default: ({ onChange }: { onChange: (voice: string) => void }) =>
    createElement("button", { onClick: () => onChange("narrator") }, "narrator"),
}));
vi.mock("../src/components/speech/BookImport", () => ({ default: () => null, FileBlockField: () => null }));
vi.mock("../src/components/speech/PodcastWriter", () => ({ default: () => null }));
vi.mock("../src/components/speech/RenderLibrary", () => ({ default: () => null }));
vi.mock("../src/components/speech/DramaIpaCorpus", () => ({ default: () => null }));
vi.mock("../src/components/UndoToast", () => ({ default: () => null }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string, data?: Record<string, unknown>) => data ? `${key}:${JSON.stringify(data)}` : key, i18n: { language: "en" } }) }));

let host: HTMLElement;
let root: Root;
const open = vi.fn();
beforeEach(() => {
  vi.clearAllMocks();
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  vi.spyOn(speechApi, "create").mockImplementation(async (body) => ({ project_id: String(body.name), project: {} } as never));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "synth" });
  vi.spyOn(api, "watchJob").mockImplementation(async (job) => job === "export" ? { file: "render.mp3" } : { failed: [] });
  vi.spyOn(speechApi, "exportCheck").mockResolvedValue({ problems: [] });
  vi.spyOn(speechApi, "export").mockResolvedValue({ job_id: "export" });
  vi.spyOn(speechApi, "exportsToFolder").mockResolvedValue({ folder: "chosen", copied: 1 });
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  delete CLOUD_ENGINE_NAMES.local;
  localStorage.removeItem("speech.start.text.blockChars");
});

const button = (label: string) => [...host.querySelectorAll("button")].find(b => b.textContent?.includes(label))!;
const click = (label: string) => act(async () => button(label).click());
const edit = (field: HTMLTextAreaElement | HTMLInputElement, value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value);
  field.dispatchEvent(new Event("input", { bubbles: true }));
});
const draft = { name: "Demo", text: "Hello\nWorld", voice: null, lang: "auto", split: "paragraphs", engine: "local", block_chars: 320 };
async function enterDraft() {
  localStorage.setItem("speech.start.way", "text");
  localStorage.setItem("speech.start.text.blockChars", JSON.stringify({ enabled: true, value: "320" }));
  vi.mocked(speechApi.create).mockResolvedValue({
    project_id: "same", project: { chapters: [{ blocks: [{ id: "b" }] }], status: {} },
  } as never);
  vi.mocked(followJob).mockImplementation(async (_, kind) => kind === "synth" ? { failed: [] } : { file: "voice.wav" });
  vi.spyOn(speechApi, "exportUrl").mockReturnValue("/voice.wav");
  await act(async () => root.render(createElement(ProjectsHome, { onOpen: open })));
  await edit(host.querySelector<HTMLInputElement>('input[aria-label="speech.name"]')!, " Demo ");
  await edit(host.querySelector("textarea")!, draft.text);
}

it("focuses the existing draft on the text tab and uses one project for playback, WAV save and editing", async () => {
  vi.spyOn(speechApi, "saveExportAs").mockResolvedValue({ path: "saved.wav" });
  await enterDraft();
  await click("narrator");
  await click("speech.way_more");
  expect(button("quick.title")).toBeUndefined();
  await click("speech.way_text");
  expect(host.querySelector('[role="dialog"]')).toBeNull();
  expect(host.querySelectorAll("textarea")).toHaveLength(1);
  expect(document.activeElement).toBe(host.querySelector("textarea"));
  expect(host.querySelector("textarea")!.value).toBe(draft.text);
  await click("quick.speak");
  await vi.waitFor(() => expect(host.querySelector("audio")?.getAttribute("src")).toBe("/voice.wav"));
  expect(speechApi.create).toHaveBeenCalledWith({ ...draft, voice: "narrator", key: expect.stringMatching(/^quick-[0-9a-f]{16}$/) });
  expect(speechApi.synth).toHaveBeenCalledWith("same", {});
  expect(speechApi.exportCheck).toHaveBeenCalledWith("same");
  expect(speechApi.export).toHaveBeenCalledWith("same", "wav");
  expect(vi.mocked(followJob).mock.calls).toEqual([["synth", "synth"], ["export", "export"]]);
  expect(speechApi.exportUrl).toHaveBeenCalledWith("same", "voice.wav");
  await click("uxhome.save");
  expect(speechApi.saveExportAs).toHaveBeenCalledWith("same", "voice.wav");
  await click("uxhome.editor");
  expect(open).toHaveBeenCalledWith("same");
  expect(speechApi.create).toHaveBeenCalledTimes(1);
  await edit(host.querySelector("textarea")!, "Changed");
  expect(host.querySelector("audio")).toBeNull();
  expect(button("uxhome.save")).toBeUndefined();
  expect(button("uxhome.editor").textContent).toContain("speech.create");
});

it("creates a dialogue without synthesis or changing the chosen language and voice", async () => {
  await enterDraft();
  await click("narrator");
  for (const value of ["ru", "lines"]) {
    const select = host.querySelector<HTMLOptionElement>(`option[value="${value}"]`)!.closest("select")!;
    await act(async () => {
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }
  await click("speech.create");
  expect(speechApi.create).toHaveBeenCalledWith({ name: "Demo", text: draft.text, voice: "narrator", lang: "ru", split: "lines", engine: "local" });
  expect(open).toHaveBeenCalledWith("same");
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("locks a queued request against double clicks and discards a late WAV after a voice change", async () => {
  await enterDraft();
  let finish!: (value: { file: string }) => void;
  vi.mocked(followJob).mockResolvedValueOnce({ failed: [] }).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await act(async () => { button("quick.speak").click(); button("quick.speak").click(); });
  await vi.waitFor(() => expect(followJob).toHaveBeenCalledTimes(2));
  expect(button("quick.speak").disabled).toBe(true);
  expect(button("speech.create").disabled).toBe(true);
  expect(speechApi.create).toHaveBeenCalledTimes(1);
  await click("narrator");
  await act(async () => finish({ file: "old.wav" }));
  expect(host.querySelector("audio")).toBeNull();
  expect(button("uxhome.editor").textContent).toContain("speech.create");
  expect(speechApi.exportUrl).not.toHaveBeenCalled();
  await click("quick.speak");
  await vi.waitFor(() => expect(host.querySelector("audio")).not.toBeNull());
  const first = vi.mocked(speechApi.create).mock.calls[0][0];
  expect(first).toEqual({ ...draft, key: expect.any(String) });
  expect(speechApi.create).toHaveBeenLastCalledWith({ ...draft, voice: "narrator", key: expect.not.stringMatching(first.key!) });
});

it("does not create or synthesize after cloud refusal and keeps the draft for retry", async () => {
  CLOUD_ENGINE_NAMES.local = "Provider";
  vi.mocked(askCloud).mockResolvedValueOnce(false).mockResolvedValueOnce(true);
  await enterDraft();
  await click("quick.speak");
  expect(askCloud).toHaveBeenCalledWith("speech", "Provider");
  expect(speechApi.create).not.toHaveBeenCalled();
  expect(speechApi.synth).not.toHaveBeenCalled();
  expect(host.querySelector("textarea")!.value).toBe(draft.text);
  await click("quick.speak");
  await vi.waitFor(() => expect(speechApi.export).toHaveBeenCalledWith("same", "wav"));
  expect(askCloud).toHaveBeenCalledTimes(2);
});

it("blocks one stale batch project, exports the next, preserves pid, and retries without synthesis", async () => {
  await act(async () => root.render(createElement(ProjectsHome, { onOpen: open })));
  const filesTab = [...host.querySelectorAll('[role="tab"]')].find((el) => el.textContent === "speech.way_files")!;
  await act(async () => (filesTab as HTMLElement).click());
  const input = [...host.querySelectorAll('input[type="file"]')].find((el) => (el as HTMLInputElement).multiple)! as HTMLInputElement;
  const files = [new File(["one"], "one.txt"), new File(["two"], "two.txt")];
  Object.defineProperty(input, "files", { configurable: true, value: files });
  vi.spyOn(speechApi, "exportCheck").mockResolvedValueOnce({ problems: [{ block: "b", state: "stale" }] }).mockResolvedValueOnce({ problems: [] });
  await act(async () => input.dispatchEvent(new Event("change", { bubbles: true })));
  const save = [...host.querySelectorAll("button")].find((b) => b.textContent?.includes("batch.saveAll"))!;
  await act(async () => save.click());
  expect(speechApi.exportCheck).toHaveBeenCalledTimes(2);
  expect(speechApi.export).toHaveBeenCalledTimes(1);
  expect(host.textContent).toContain("projectExportGuard.blocked");
  const openIssue = [...host.querySelectorAll("button")].find((b) => b.textContent === "batch.open")!;
  await act(async () => openIssue.click());
  expect(open).toHaveBeenCalledWith("one");
  vi.mocked(speechApi.exportCheck).mockResolvedValue({ problems: [] });
  await act(async () => save.click());
  expect(speechApi.synth).toHaveBeenCalledTimes(2);
  expect(speechApi.export).toHaveBeenCalledTimes(2);
  expect(speechApi.exportCheck).toHaveBeenCalledTimes(3);
  expect(speechApi.exportCheck).toHaveBeenLastCalledWith("one");
  expect(speechApi.exportsToFolder).toHaveBeenLastCalledWith("one", ["render.mp3"], "chosen");
  expect(host.textContent).not.toContain("projectExportGuard.blocked");
  expect(save.textContent).toContain("batch.saveAll");
  await act(async () => save.click());
  expect(speechApi.exportCheck).toHaveBeenCalledTimes(5);
  expect(speechApi.exportsToFolder).toHaveBeenNthCalledWith(3, "one", ["render.mp3"], undefined);
  expect(speechApi.synth).toHaveBeenCalledTimes(2);
});

it("keeps a healthy project outstanding after picker cancellation and saves it on retry", async () => {
  await act(async () => root.render(createElement(ProjectsHome, { onOpen: open })));
  await act(async () => ([...host.querySelectorAll('[role="tab"]')].find((el) => el.textContent === "speech.way_files") as HTMLElement).click());
  const input = [...host.querySelectorAll('input[type="file"]')].find((el) => (el as HTMLInputElement).multiple)! as HTMLInputElement;
  Object.defineProperty(input, "files", { configurable: true, value: [new File(["one"], "one.txt"), new File(["two"], "two.txt")] });
  vi.spyOn(speechApi, "exportCheck").mockResolvedValueOnce({ problems: [{ block: "b", state: "failed" }] }).mockResolvedValueOnce({ problems: [] });
  vi.mocked(speechApi.exportsToFolder).mockResolvedValueOnce({ folder: "", copied: 0 });
  await act(async () => input.dispatchEvent(new Event("change", { bubbles: true })));
  const save = [...host.querySelectorAll("button")].find((b) => b.textContent?.includes("batch.saveAll"))!;
  await act(async () => save.click());
  expect(speechApi.export).toHaveBeenCalledTimes(1);
  expect(host.textContent).toContain("projectExportGuard.folderCancelled");
  expect(save.textContent).toContain("projectExportGuard.retry");
  vi.mocked(speechApi.exportCheck).mockResolvedValue({ problems: [] });
  await act(async () => save.click());
  expect(speechApi.exportCheck).toHaveBeenCalledTimes(4);
  expect(speechApi.export).toHaveBeenCalledTimes(3);
  expect(speechApi.synth).toHaveBeenCalledTimes(2);
});

it("copies all parts, retries a copy that saved zero files, and never submits a missing file", async () => {
  await act(async () => root.render(createElement(ProjectsHome, { onOpen: open })));
  await act(async () => ([...host.querySelectorAll('[role="tab"]')].find((el) => el.textContent === "speech.way_files") as HTMLElement).click());
  const input = [...host.querySelectorAll('input[type="file"]')].find((el) => (el as HTMLInputElement).multiple)! as HTMLInputElement;
  Object.defineProperty(input, "files", { configurable: true, value: ["one", "two", "three"].map((name) => new File([name], name + ".txt")) });
  await act(async () => input.dispatchEvent(new Event("change", { bubbles: true })));
  vi.mocked(api.watchJob)
    .mockResolvedValueOnce({ files: ["a.mp3", "b.mp3"] })
    .mockResolvedValueOnce({ file: "two.mp3" })
    .mockResolvedValueOnce({ files: ["c.mp3", ""] });
  vi.mocked(speechApi.exportsToFolder)
    .mockResolvedValueOnce({ folder: "chosen", copied: 2 })
    .mockResolvedValueOnce({ folder: "chosen", copied: 0 });
  const save = [...host.querySelectorAll("button")].find((b) => b.textContent?.includes("batch.saveAll"))!;
  await act(async () => save.click());
  expect(speechApi.exportsToFolder).toHaveBeenCalledTimes(2);
  expect(speechApi.exportsToFolder).toHaveBeenNthCalledWith(1, "one", ["a.mp3", "b.mp3"], undefined);
  expect(host.querySelectorAll('[role="alert"]')).toHaveLength(2);
  expect(save.textContent).toContain("projectExportGuard.retry");
  await act(async () => save.click());
  expect(vi.mocked(speechApi.exportsToFolder).mock.calls.slice(2)).toEqual([
    ["two", ["render.mp3"], "chosen"], ["three", ["render.mp3"], "chosen"],
  ]);
  expect(host.querySelectorAll('[role="alert"]')).toHaveLength(0);
  expect(speechApi.synth).toHaveBeenCalledTimes(3);
});

it("retries every project when the format changes", async () => {
  await act(async () => root.render(createElement(ProjectsHome, { onOpen: open })));
  await act(async () => ([...host.querySelectorAll('[role="tab"]')].find((el) => el.textContent === "speech.way_files") as HTMLElement).click());
  const input = [...host.querySelectorAll('input[type="file"]')].find((el) => (el as HTMLInputElement).multiple)! as HTMLInputElement;
  Object.defineProperty(input, "files", { configurable: true, value: [new File(["one"], "one.txt"), new File(["two"], "two.txt")] });
  await act(async () => input.dispatchEvent(new Event("change", { bubbles: true })));
  const save = [...host.querySelectorAll("button")].find((b) => b.textContent?.includes("batch.saveAll"))!;
  await act(async () => save.click());
  const format = [...host.querySelectorAll("select")].find((select) => [...select.options].some((option) => option.value === "wav"))!;
  await act(async () => {
    format.value = "wav";
    format.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await act(async () => save.click());
  expect(speechApi.export).toHaveBeenCalledTimes(4);
  await act(async () => {
    format.value = "mp3";
    format.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(host.textContent).not.toContain("batch.saved");
  await act(async () => save.click());
  expect(vi.mocked(speechApi.export).mock.calls.map(([pid, f]) => [pid, f])).toEqual([
    ["one", "mp3"], ["two", "mp3"], ["one", "wav"], ["two", "wav"], ["one", "mp3"], ["two", "mp3"],
  ]);
});

it("locks batch close, navigation, settings, and new project actions during save", async () => {
  await act(async () => root.render(createElement(ProjectsHome, { onOpen: open })));
  await act(async () => ([...host.querySelectorAll('[role="tab"]')].find((el) => el.textContent === "speech.way_files") as HTMLElement).click());
  const input = [...host.querySelectorAll('input[type="file"]')].find((el) => (el as HTMLInputElement).multiple)! as HTMLInputElement;
  Object.defineProperty(input, "files", { configurable: true, value: [new File(["one"], "one.txt")] });
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); await new Promise((resolve) => setTimeout(resolve, 0)); });
  let finishCopy!: (value: { folder: string; copied: number }) => void;
  vi.mocked(speechApi.exportsToFolder).mockImplementationOnce(() => new Promise((resolve) => { finishCopy = resolve; }));
  const save = [...host.querySelectorAll("button")].find((b) => b.textContent?.includes("batch.saveAll"))!;
  expect(save.disabled).toBe(false);
  expect([...host.querySelectorAll("button")].some((b) => b.textContent === "batch.open")).toBe(true);
  await act(async () => { save.click(); await Promise.resolve(); });
  const close = host.querySelector('button[aria-label="a11y.close"]') as HTMLButtonElement;
  const format = [...host.querySelectorAll("select")].find((select) => [...select.options].some((option) => option.value === "wav")) as HTMLSelectElement;
  const openProject = [...host.querySelectorAll("button")].find((b) => b.textContent === "batch.open") as HTMLButtonElement;
  const newBatch = [...host.querySelectorAll("button")].find((b) => b.textContent?.includes("batch.speechOpen")) as HTMLButtonElement;
  expect(close.disabled).toBe(true);
  expect(format.disabled).toBe(true);
  if (openProject) expect(openProject.disabled).toBe(true);
  expect(newBatch.disabled).toBe(true);
  await act(async () => finishCopy({ folder: "chosen", copied: 1 }));
  expect(format.disabled).toBe(false);
});
