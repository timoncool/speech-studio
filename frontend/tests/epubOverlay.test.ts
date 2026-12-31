import { act, createElement } from "react";
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from "vitest";
import ExportDialog from "../src/components/speech/ExportDialog";
import { clock } from "../src/lib/listen";
import { followJob } from "../src/lib/followJob";
import { JobCancelledError } from "../src/lib/api";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import en from "../src/locales/en.json";
import idea05 from "../src/locales/additions/idea05.json";
import uxexport from "../src/locales/additions/uxexport.json";
import { block, project, settings } from "./support/factories";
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

const t = { ...en, speech: { ...en.speech, ...idea05.en.speech } };
const chapterOne = "first";
const chapterTwo = "two +/&?";
const bookFile = "Книга & <1>.epub";
const manifestFile = "Книга & <1>.sha256";

const ready = () => new Response(JSON.stringify({ problems: [] }), { headers: { "Content-Type": "application/json" } });
const json = (body: unknown) => new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });

let flush: Mock<() => Promise<void>>;
let request: Mock<(url: string, init?: RequestInit) => Promise<Response>>;
let done: Mock<(file: string) => void>;
let close: Mock<() => void>;

function bookProject(): SpeechProject {
  const p = project([], { settings: settings({ loudness: "off", export_name: "", clip_name: "" }) });
  p.chapters = [
    { id: chapterOne, title: "Intro & <", blocks: [block(chapterOne, "First line.")] },
    { id: chapterTwo, title: "Intro & <", blocks: [block(chapterTwo, "Second line.")] },
  ];
  return p;
}

async function open(projectValue = bookProject()) {
  const mounted = await mount(createElement(ExportDialog, {
    pid: "book", project: projectValue, flush,
    onClose: close, onDone: done, onVoiceMissing: vi.fn(), onChange: vi.fn(),
  }));
  return mounted;
}

const buttons = (container: HTMLElement) => [...container.querySelectorAll<HTMLButtonElement>("button")];
const runButton = (container: HTMLElement) => buttons(container).find((button) => button.textContent === t.speech.exportRun);
const modeButton = (container: HTMLElement, mode: "epub" | "audio") =>
  buttons(container).find(button => button.hasAttribute("aria-pressed") && button.textContent === uxexport.en.uxexport[mode])!;
const formatButton = (container: HTMLElement, name: string) => buttons(container).find((button) => button.textContent === name)!;
const splitSelect = (container: HTMLElement) => container.querySelector<HTMLOptionElement>('option[value="-1"]')?.closest("select");
const scopeSelect = (container: HTMLElement) => container.querySelector<HTMLSelectElement>("select")!;
const checkboxLabelled = (container: HTMLElement, text: string) => {
  const label = [...container.querySelectorAll("label")].find((item) => item.textContent?.includes(text));
  return label?.querySelector<HTMLInputElement>('input[type="checkbox"]') ?? null;
};
const exportPosts = () => request.mock.calls.filter(([url, init]) => init?.method === "POST" && String(url).endsWith("/export"))
  .map(([, init]) => JSON.parse(String(init?.body)));

async function click(element: HTMLElement) {
  await act(async () => element.click());
}

async function select(element: HTMLSelectElement, value: string) {
  await act(async () => {
    element.value = value;
    element.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

beforeEach(() => {
  flush = vi.fn<() => Promise<void>>().mockResolvedValue(undefined);
  request = vi.fn<(url: string, init?: RequestInit) => Promise<Response>>().mockImplementation(async (url, init) => {
    if (init?.method === "POST" && url.endsWith("/export")) return json({ job_id: "job" });
    if (String(url).includes("/exports/")) return new Response(new Uint8Array([80, 75, 3, 4]), { headers: { "Content-Type": "application/zip" } });
    return ready();
  });
  done = vi.fn<(file: string) => void>();
  close = vi.fn<() => void>();
  vi.stubGlobal("fetch", request);
  vi.stubGlobal("navigator", {
    canShare: vi.fn(() => true),
    share: vi.fn(async () => undefined),
    clipboard: { writeText: vi.fn(async () => undefined) },
  });
  vi.mocked(followJob).mockReset();
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("synchronized EPUB export dialog", () => {
  it("switches from MP3 with chapter splitting to EPUB, hides conflicting fields and restores the audio choice", async () => {
    vi.mocked(followJob)
      .mockResolvedValueOnce({ file: bookFile, manifest: manifestFile, duration: 2, sync: "word" })
      .mockResolvedValueOnce({ file: "Book.mp3", duration: 2 });
    const { container } = await open();

    await click(formatButton(container, "mp3"));
    await select(splitSelect(container)!, "-1");
    expect(checkboxLabelled(container, t.speech.perBlock)).not.toBeNull();
    expect(checkboxLabelled(container, t.speech.stems)).not.toBeNull();
    expect(container.querySelector('input[name="export_name"]')).not.toBeNull();
    await click(modeButton(container, "epub"));

    expect(formatButton(container, "mp3")).toBeUndefined();
    expect(splitSelect(container)).toBeUndefined();
    expect(checkboxLabelled(container, t.speech.perBlock)).toBeNull();
    expect(checkboxLabelled(container, t.speech.stems)).toBeNull();
    expect(container.querySelector('input[name="export_name"]')).toBeNull();

    await click(runButton(container)!);
    expect(exportPosts()).toEqual([{ format: "epub" }]);
    expect(done).toHaveBeenCalledWith(bookFile);
    expect(container.textContent).toContain(bookFile);
    expect(container.textContent).toContain(manifestFile);

    await click(modeButton(container, "audio"));
    expect(container.textContent).not.toContain(bookFile);
    expect(formatButton(container, "mp3").disabled).toBe(false);
    expect(splitSelect(container)!.value).toBe("-1");
    expect(splitSelect(container)!.disabled).toBe(false);

    await click(runButton(container)!);
    expect(exportPosts()).toEqual([
      { format: "epub" },
      { format: "mp3", per_block: false, per_chapter: true },
    ]);
  });

  it("checks the selected area, keeps a fresh flush before the job and discards a late result from another chapter", async () => {
    let late!: (value: unknown) => void;
    vi.mocked(followJob).mockReturnValueOnce(new Promise((resolve) => { late = resolve; }));
    const { container } = await open();

    await select(scopeSelect(container), chapterTwo);
    expect(flush).toHaveBeenCalledTimes(2);
    expect(request.mock.calls.at(-1)?.[0]).toMatch(/\/projects\/book\/export-check\?chapter=two%20%2B%2F%26%3F$/);
    await click(modeButton(container, "epub"));
    expect(flush).toHaveBeenCalledTimes(3);
    await click(runButton(container)!);
    expect(exportPosts()).toEqual([{ format: "epub", chapter: chapterTwo }]);
    expect(flush).toHaveBeenCalledTimes(4);

    await select(scopeSelect(container), "");
    await act(async () => late({ file: "stale.epub", manifest: "stale.sha256", duration: 1, sync: "word" }));
    expect(container.textContent).not.toContain("stale.epub");
    expect(container.textContent).not.toContain("stale.sha256");
    expect(done).not.toHaveBeenCalled();

    flush.mockRejectedValueOnce(new Error("save rejected"));
    await click(runButton(container)!);
    expect(exportPosts()).toHaveLength(1);
    expect(container.textContent).toContain("save rejected");
    expect(flush).toHaveBeenCalledTimes(6);
  });

  it("shows honest phrase precision, resets old files on error and downloads the returned book through exportUrl", async () => {
    vi.mocked(followJob)
      .mockResolvedValueOnce({ file: bookFile, manifest: manifestFile, duration: 65.5, sync: "phrase" })
      .mockRejectedValueOnce(new Error("encoding failed"));
    const url = vi.spyOn(speechApi, "exportUrl");
    const save = vi.spyOn(speechApi, "saveExportAs").mockResolvedValue({ path: "D:/saved.epub" });
    const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
    const { container } = await open();

    await click(modeButton(container, "epub"));
    await click(runButton(container)!);
    expect(container.textContent).toContain(t.speech.epubDone.replace("{{file}}", bookFile));
    expect(container.textContent).toContain(t.speech.epubDuration.replace("{{time}}", clock(65.5)));
    expect(container.textContent).toContain(t.speech.epubPhraseLimit);
    expect(play).not.toHaveBeenCalled();
    expect(url).not.toHaveBeenCalled();

    const bookSave = [...container.querySelectorAll<HTMLButtonElement>("button[title]")].find((button) => button.title === bookFile)!;
    await click(bookSave);
    expect(save).toHaveBeenCalledWith("book", bookFile);

    const shareButtons = [...container.querySelectorAll<HTMLButtonElement>(`button[aria-label="${t.share.title}"]`)];
    await click(shareButtons[0]);
    const send = [...container.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]')]
      .find((button) => button.textContent === t.share.file)!;
    await click(send);
    expect(url).toHaveBeenCalledWith("book", bookFile);
    expect(request.mock.calls.some(([called]) => String(called).includes(`/projects/book/exports/${encodeURIComponent(bookFile)}`))).toBe(true);

    await select(scopeSelect(container), chapterOne);
    expect(container.textContent).not.toContain(bookFile);
    await click(modeButton(container, "epub"));
    await click(runButton(container)!);
    expect(container.textContent).toContain("encoding failed");
    expect(container.textContent).not.toContain(bookFile);
    expect(container.textContent).not.toContain(manifestFile);

    vi.mocked(followJob).mockResolvedValueOnce({ file: "Second.epub", manifest: "Second.sha256", duration: 3, sync: "mixed" });
    await click(runButton(container)!);
    expect(container.textContent).toContain("Second.epub");
    expect(container.textContent).toContain(t.speech.epubPhraseLimit);
    expect(container.textContent).not.toContain("encoding failed");
    expect(container.textContent).not.toContain(bookFile);
  });

  it("clears an old EPUB result on a cancelled run and closes without sending anything", async () => {
    vi.mocked(followJob)
      .mockResolvedValueOnce({ file: bookFile, manifest: manifestFile, duration: 2, sync: "word" })
      .mockRejectedValueOnce(new JobCancelledError());
    const { container, unmount } = await open();
    await click(modeButton(container, "epub"));
    await click(runButton(container)!);
    expect(container.textContent).toContain(bookFile);

    await select(scopeSelect(container), chapterOne);
    expect(container.textContent).not.toContain(bookFile);
    await click(runButton(container)!);
    expect(container.querySelector('[role="alert"]')?.textContent).toBe("Export stopped");
    expect(done).toHaveBeenCalledTimes(1);
    expect(done).toHaveBeenCalledWith(bookFile);
    expect(container.textContent).not.toContain(bookFile);
    expect(container.textContent).not.toContain(manifestFile);
    expect(exportPosts()).toHaveLength(2);

    const closeButton = buttons(container).find((button) => button.getAttribute("aria-label") === t.a11y.close)!;
    await click(closeButton);
    expect(close).toHaveBeenCalledTimes(1);
    await unmount();
    expect(container.isConnected).toBe(false);
  });
});
