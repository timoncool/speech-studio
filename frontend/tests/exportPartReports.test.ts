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
const request = vi.fn<(url: string, init?: RequestInit) => Promise<Response>>();
const response = (body: unknown) => new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });

beforeEach(() => {
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  flush.mockReset().mockResolvedValue(undefined);
  done.mockReset();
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
      pid: "book", project, flush, onClose: vi.fn(), onDone: done, onVoiceMissing: vi.fn(), onChange: vi.fn(),
    }));
  });
}

const buttons = () => [...container.querySelectorAll("button")];
const runButton = () => buttons().find((button) => button.textContent === "Make the file");
const click = async (button: HTMLElement) => { await act(async () => button.click()); };
const scope = () => container.querySelector("select")!;
async function select(value: string, element = scope()) {
  await act(async () => {
    element.value = value;
    element.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

const book = {
  settings: { loudness: "acx" },
  chapters: ["first", "second", "third", "last"].map((id) => ({ id, title: "Intro", blocks: [{ id }] })),
} as SpeechProject;
const report = (rms: number, peak: number) => ({
  passed: rms >= -23 && rms <= -18 && peak <= -3,
  checks: [
    { name: "rms", value: rms, passed: rms >= -23 && rms <= -18 },
    { name: "peak", value: peak, passed: peak <= -3 },
    { name: "head", value: 0.8, passed: true },
    { name: "length", value: 90, passed: true },
  ],
});
const outputs = () => [...container.querySelectorAll("ol > li")];

it.each([
  { source: "local", setting: "export_name" },
  { source: "external", setting: "export_name" },
  { source: "local", setting: "clip_name" },
  { source: "external", setting: "clip_name" },
] as const)("invalidates pending and accepted files on $source edits to $setting without losing permissions", async ({ source, setting }) => {
  let project = structuredClone(book);
  const render = () => root.render(createElement(ExportDialog, {
    pid: "book", project, flush: () => flush(), onClose: vi.fn(), onDone: done, onVoiceMissing: vi.fn(),
    onChange: (edit) => { project = edit(project); render(); },
  }));
  const pending = () => response({ problems: [{ block: "first", state: "pending" }] });
  let finishCheck!: (response: Response) => void;
  request.mockImplementation(async (url) => url.endsWith("/export") ? response({ job_id: "job" }) : pending())
    .mockReturnValueOnce(new Promise<Response>((resolve) => { finishCheck = resolve; }));
  await act(async () => render());
  const external = async (key: string, value: string) => {
    project = { ...project, settings: { ...project.settings, [key]: value } };
    await act(async () => render());
  };
  await external(setting, "Initial {n}");
  await act(async () => finishCheck(pending()));
  expect(request).toHaveBeenCalledTimes(1);
  const permission = container.querySelector<HTMLInputElement>('[role="alert"] input[type="checkbox"]')!;
  const clips = setting === "clip_name";
  if (clips) {
    const label = [...container.querySelectorAll("label")].find((l) => l.textContent?.includes("Each block as a separate file"))!;
    await click(label.querySelector("input")!);
  }
  await click(permission);
  expect(permission.checked).toBe(true);
  const editor = () => container.querySelector<HTMLInputElement>(`input[name="${setting}"]`)!;
  const input = editor();
  const change = async (value: string) => {
    input.focus();
    if (source === "external") {
      await external(setting, value);
    } else {
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
    }
    expect(editor()).toBe(input);
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe(value);
    expect(permission.isConnected && permission.checked).toBe(true);
  };
  const result = (file: string) => {
    const part = { file, duration: 90, acx: report(-19.8, -4.8) };
    return clips ? { files: [file], parts: [part], recipe: "Book/recipe.json" } : { ...part, table: "joined.csv" };
  };
  let finishJob!: (output: unknown) => void;
  const file = clips ? "Book/Current.mp3" : "Current.mp3";
  vi.mocked(followJob).mockReturnValueOnce(new Promise((resolve) => { finishJob = resolve; }))
    .mockResolvedValue(result(file));
  await click(runButton()!);
  await change("Current {n}");
  expect(runButton()!.disabled).toBe(true);
  await act(async () => finishJob(result("obsolete.mp3")));
  expect(done).not.toHaveBeenCalled();
  expect(outputs()).toHaveLength(0);
  expect(container.textContent).not.toContain("obsolete.mp3");
  await click(runButton()!);
  expect(outputs()[0].textContent).toContain(file);
  expect(outputs()[0].textContent).toContain("-19.8 dB");
  if (!clips) expect(buttons().some((button) => button.title === "joined.csv")).toBe(true);
  await change("Updated {n}");
  expect(outputs()).toHaveLength(0);
  expect(container.textContent).not.toMatch(/Current\.mp3|-19\.8 dB|Save all/);
  expect(buttons().some((button) => button.title === "joined.csv" || button.title === file)).toBe(false);
  expect(flush).toHaveBeenCalledTimes(3);
  expect(followJob).toHaveBeenCalledTimes(2);
  expect(runButton()!.disabled).toBe(false);
});

it.each(["export_name", "clip_name"] as const)("keeps an export started just after clearing %s when save omits the empty value", async (setting) => {
  let project = structuredClone(book);
  project.settings[setting] = "{n}";
  const render = () => root.render(createElement(ExportDialog, {
    pid: "book", project, flush, onClose: vi.fn(), onDone: done, onVoiceMissing: vi.fn(),
    onChange: (edit) => { project = edit(project); render(); },
  }));
  await act(async () => render());
  await select("second");
  const clips = setting === "clip_name";
  if (clips) await click(container.querySelector<HTMLInputElement>('input[type="checkbox"]')!);
  const input = container.querySelector<HTMLInputElement>(`input[name="${setting}"]`)!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(project.settings[setting]).toBe("");
  let saved!: () => void;
  flush.mockReturnValueOnce(new Promise<void>((resolve) => { saved = resolve; }));
  const file = clips ? "Book/001 Intro.mp3" : "02 Intro.mp3";
  const part = { file, duration: 90, acx: report(-20.3, -4.3) };
  vi.mocked(followJob).mockResolvedValueOnce(clips ? { files: [file], parts: [part] } : part);
  await click(runButton()!);
  expect(runButton()!.disabled).toBe(true);
  project = structuredClone(project);
  delete project.settings[setting];
  await act(async () => render());
  expect(input.isConnected && input.value === "").toBe(true);
  await act(async () => saved());
  const posts = request.mock.calls.filter(([, init]) => init?.method === "POST");
  expect(posts).toHaveLength(1);
  expect(JSON.parse(String(posts[0][1]?.body))).toMatchObject({ chapter: "second", per_block: clips });
  expect(followJob).toHaveBeenCalledTimes(1);
  expect(outputs()[0].textContent).toContain(file);
  expect(outputs()[0].textContent).toContain("-20.3 dB");
  expect(outputs()[0].textContent).toContain("-4.3 dB");
});

it("distinguishes timed parts from their source chapter and reports every ACX clip", async () => {
  await mount(book);
  await select("second");
  const parts = [
    { file: "02 Intro (Part 1).mp3", chapter_number: 2, chapter_title: "Intro", part_number: 1, duration: 3550, acx: report(-20, -5) },
    { file: "02 Intro (Part 2).mp3", chapter_number: 2, chapter_title: "Intro", part_number: 2, duration: 120, acx: report(-27, -4) },
  ];
  vi.mocked(followJob).mockResolvedValueOnce({ file: parts[0].file, parts });
  await select("60", container.querySelector<HTMLOptionElement>('option[value="60"]')!.parentElement as HTMLSelectElement);
  await click(runButton()!);
  expect(outputs()[0].textContent).toContain("Chapter 2: Intro");
  expect(outputs()[0].textContent).toContain(parts[0].file);
  expect(outputs()[0].textContent).toContain("Part 1 · 59:10");
  expect(outputs()[1].textContent).toContain("Chapter 2: Intro");
  expect(outputs()[1].textContent).toContain(parts[1].file);
  expect(outputs()[1].textContent).toContain("Part 2 · 2:00");
  await click(container.querySelector<HTMLInputElement>('input[type="checkbox"]')!);
  expect(outputs()).toHaveLength(0);
  const clips = parts.map((part, i) => ({ ...part, file: `Book/0${i + 1} Intro.mp3`, duration: 4 + i }));
  const files = clips.map((clip) => clip.file);
  vi.mocked(followJob).mockResolvedValueOnce({ files, parts: clips, recipe: "Book/recipe.json", skipped: 0 });
  await click(runButton()!);
  expect(container.textContent).toContain("Blocks skipped during export: 0");
  expect(outputs()).toHaveLength(2);
  expect(outputs()[0].textContent).toContain("Book/01 Intro.mp3");
  expect(outputs()[0].textContent).toContain("Part 1 · 0:04");
  expect(outputs()[0].textContent).toContain("meets ACX");
  expect(outputs()[1].textContent).toContain("Book/02 Intro.mp3");
  expect(outputs()[1].textContent).toContain("Part 2 · 0:05");
  expect(outputs()[1].textContent).toContain("does not meet ACX");
  expect(outputs()[1].textContent).toContain("-27.0 dB");
  const copy = vi.spyOn(speechApi, "exportsToFolder").mockResolvedValue({ folder: "out" });
  await click(buttons().find((b) => b.textContent?.includes("Save all"))!);
  expect(copy).toHaveBeenCalledWith("book", [...files, "Book/recipe.json"]);
});

it("shows a legacy single ACX result with the selected chapter number, then clears it on format change and failure", async () => {
  await mount(book);
  await select("second");
  vi.mocked(followJob).mockResolvedValueOnce({ file: "02 Intro.mp3", duration: 90, acx: report(-20.2, -4.5) });
  await click(runButton()!);
  expect(outputs()).toHaveLength(1);
  const text = outputs()[0].textContent;
  expect(text).toContain("Part 2 · 1:30");
  expect(text).toContain("02 Intro.mp3");
  expect(text).toContain("meets ACX");
  expect(text).toContain("Average level -20.2 dB");
  expect(text).toContain("Peaks -4.5 dB");
  expect(text).toContain("0.80 s");
  expect(text).toContain("1.5 min");
  await click(buttons().find((b) => b.textContent === "wav")!);
  expect(outputs()).toHaveLength(0);
  vi.mocked(followJob).mockRejectedValueOnce(new Error("codec failed"));
  await click(runButton()!);
  expect(container.textContent).toContain("codec failed");
  expect(container.textContent).not.toMatch(/02 Intro.mp3|meets ACX|-20.2/);
});

it("associates each measured file with its own report and saves every distinct artifact once", async () => {
  const parts = [
    { file: "Intro.part.mp3", duration: 61, chapter_number: 2, acx: report(-19.3, -4.1), table: "a.csv",
      subtitle_files: ["a.srt", "a.lrc"], subtitles: "a.srt", chapters: "a.chapters.txt" },
    { file: "Intro.mp3", duration: 125, chapter_number: 3, acx: report(-25.7, -1.2),
      timings: "b.timings.json", recipe: "b.recipe.json", player: "b.player.html" },
    { file: "intro (2).mp3", duration: 63, chapter_number: 4, subtitles: "c.srt" },
  ];
  const copy = vi.spyOn(speechApi, "exportsToFolder").mockResolvedValue({ folder: "saved folder" });
  vi.mocked(followJob).mockResolvedValueOnce({ ...parts[0], parts, acx: report(-21.9, -5.8), manifest: "Book.sha256", stems: "voices.zip", stems_float: "voices.wav.zip" });
  await mount(book);
  await click(runButton()!);
  expect(outputs()).toHaveLength(3);
  const [first, second, third] = outputs().map((li) => li.textContent);
  expect(first).toContain("Part 2 · 1:01");
  expect(first).toContain("Intro.part.mp3");
  expect(first).toContain("meets ACX");
  expect(first).toContain("-19.3 dB");
  expect(first).toContain("-4.1 dB");
  expect(second).toContain("Part 3 · 2:05");
  expect(second).toContain("Intro.mp3");
  expect(second).toContain("does not meet ACX");
  expect(second).toContain("-25.7 dB");
  expect(second).toContain("-1.2 dB");
  expect(third).toContain("Part 4 · 1:03");
  expect(third).toContain("intro (2).mp3");
  expect(third).toContain("No ACX report");
  expect(third).not.toContain("meets ACX");
  expect(container.textContent).not.toMatch(/-21.9|-5.8/);
  const expected = [...parts.map((p) => p.file), "a.csv", "a.srt", "a.lrc", "a.chapters.txt",
    "b.timings.json", "b.recipe.json", "b.player.html", "c.srt", "Book.sha256", "voices.zip", "voices.wav.zip"];
  for (const file of expected) expect(buttons().filter((b) => b.title === file)).toHaveLength(1);
  await click(buttons().find((b) => b.textContent?.includes("Save all"))!);
  expect(copy.mock.calls[0][1].toSorted()).toEqual(expected.toSorted());
  expect(container.textContent).toContain("saved folder");
  expect(followJob).toHaveBeenCalledTimes(1);
  await select("third");
  expect(outputs()).toHaveLength(0);
  expect(container.textContent).not.toContain("saved folder");
});

it("reveals the last artifact's share menu inside a keyboard-scrollable list", async () => {
  const parts = Array.from({ length: 40 }, (_, i) => ({ file: `${"Long chapter ".repeat(12)}${i}.mp3`, duration: 60 }));
  vi.mocked(followJob).mockResolvedValueOnce({ ...parts[0], parts });
  await mount(book);
  await click(runButton()!);
  const list = container.querySelector("ol")!;
  const trigger = outputs()[39].querySelector<HTMLButtonElement>('button[aria-haspopup="menu"]')!;
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => frames.push(callback));
  trigger.focus();
  await click(trigger);
  const menu = outputs()[39].querySelector<HTMLElement>('[role="menu"]')!;
  expect(trigger.getAttribute("aria-expanded")).toBe("true");
  const reveal = vi.fn();
  Object.defineProperty(menu, "scrollIntoView", { value: reveal });
  frames.forEach((frame) => frame(0));
  expect(reveal).toHaveBeenCalledWith({ block: "nearest", inline: "nearest" });
  expect(list.tabIndex).toBe(0);
  expect(list.classList.contains("overflow-y-auto")).toBe(true);
  expect(menu.closest('[role="dialog"]')?.className).toContain("[&_[role=menu]]:col-span-full");
  expect(menu.closest('[role="dialog"]')?.className).toContain("[&_[role=menu]]:max-w-full");
  const item = menu.querySelector<HTMLElement>("a")!;
  item.focus();
  expect(document.activeElement).toBe(item);
  await select("second");
  expect(menu.isConnected).toBe(false);
  frames.forEach((frame) => frame(1));
  expect(reveal).toHaveBeenCalledTimes(1);
});

it("keeps a long legacy multipart list keyboard accessible without treating the old book report as a pass", async () => {
  const parts = Array.from({ length: 40 }, (_, i) => ({ file: `Book ${i + 1}.mp3`, duration: 60 + i }));
  vi.mocked(followJob).mockResolvedValueOnce({ ...parts[0], acx: report(-20, -6), parts });
  await mount(book);
  await click(runButton()!);
  const list = container.querySelector("ol")!;
  list.focus();
  expect(document.activeElement).toBe(list);
  expect(list.classList.contains("overflow-y-auto")).toBe(true);
  expect(outputs()).toHaveLength(40);
  expect(outputs()[39].textContent).toContain("Book 40.mp3");
  expect(outputs()[39].textContent).toContain("1:39");
  expect(outputs().every((row) => row.textContent?.includes("No ACX report"))).toBe(true);
  expect(list.textContent).not.toContain("meets ACX");
});
