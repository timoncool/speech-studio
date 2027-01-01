import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, WINDOW_ID } from "../src/lib/api";
import { blockOptions, readBlockLimit } from "../src/lib/fileBlockLimit";
import type { BookPreview } from "../src/lib/speech";
import { bundles, LANGS } from "../src/locales/additions";
import additions from "../src/locales/additions/issue082.json";

const consent = vi.hoisted(() => vi.fn<() => Promise<boolean>>());
vi.mock("../src/lib/cloudConsent", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/cloudConsent")>(),
  askCloud: consent,
}));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(),
  useEngines: () => [
    { id: "higgs", name: "Higgs", unavailable: null, needs_voice: false, languages: [] },
    { id: "openrouter", name: "OpenRouter", unavailable: null, needs_voice: false, languages: [] },
  ],
}));
vi.mock("../src/components/speech/PodcastWriter", () => ({ default: () => null }));
vi.mock("../src/components/speech/RenderLibrary", () => ({ default: () => null }));

const { default: ProjectsHome } = await vi.importActual<{
  default: ComponentType<{ onOpen: (pid: string) => void }>;
}>("../src/components/speech/ProjectsHome");
const { default: BookImport } = await vi.importActual<{
  default: ComponentType<{
    preview: BookPreview; into?: string; beforeSubmit?: () => Promise<void>;
    onClose: () => void; onCreated: (pid: string) => void;
  }>;
}>("../src/components/speech/BookImport");

const preview: BookPreview = {
  id: "cached", title: "Book", author: "", lang: "en", cover: false,
  chapters: [{ index: 1, title: "First", chars: 10, est_secs: 5, head: "Intro", skip: null }],
  removed: { notes: 0, links: 0 }, names: [],
};
const stats = { kept: 1, added: 2, dropped: 3, dropped_voiced: 1 };
const sources = [{ name: "one.txt", text: "a\r\nb" }, { name: "two.txt", text: "c\nd" }];
const files = sources.map(({ name, text }) => new File([text], name));
const open = vi.fn();
const post = vi.fn<(path: string, init: RequestInit) => Promise<Response>>();
const flush = vi.fn<() => Promise<void>>();
let container: HTMLDivElement;
let root: Root;
let platform: string;

beforeEach(() => {
  platform = "windows";
  const storage = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => storage.get(key) ?? null,
    setItem: (key: string, value: string) => storage.set(key, value),
  });
  consent.mockReset().mockResolvedValue(true);
  open.mockReset();
  post.mockReset();
  flush.mockReset().mockResolvedValue(undefined);
  vi.spyOn(api, "watchJob").mockResolvedValue({});
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    if (init.method === "POST") return post(path, init);
    if (path === "/engine/presets") return Response.json({
      presets: [], current: "local", hardware: { platform, ready_tts: platform === "windows" ? ["higgs"] : [], ffmpeg_available: true },
    });
    if (path === "/projects") return Response.json({ projects: [] });
    throw new Error(path);
  });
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

function reply(body: unknown, status = 200) {
  post.mockResolvedValueOnce(Response.json(body, { status }));
}

function pending() {
  let finish!: (body: unknown) => void;
  post.mockReturnValueOnce(new Promise<Response>(resolve => { finish = body => resolve(Response.json(body)); }));
  return async (body: unknown) => { await act(async () => { finish(body); }); };
}

function body(index: number, route = "/projects") {
  const [path, init] = post.mock.calls[index];
  expect(path).toBe(route);
  expect(new Headers(init.headers).get("x-speech-window")).toBe(WINDOW_ID);
  return JSON.parse(String(init.body));
}

function operation(index: number) {
  const id = new Headers(post.mock.calls[index][1].headers).get("x-book-import-id");
  expect(id).toMatch(/^[a-f0-9-]{36}$/);
  return id;
}

function button(key: string) {
  return [...container.querySelectorAll("button")].find(element => element.textContent?.startsWith(key))!;
}

async function click(element: HTMLElement) {
  await act(async () => { element.click(); });
}

async function home() {
  await act(async () => { root.render(createElement(ProjectsHome, { onOpen: open })); });
  await click(button("speech.way_files"));
}

function book(into?: string) {
  act(() => root.render(createElement(BookImport, { preview, into, beforeSubmit: flush, onClose: vi.fn(), onCreated: open })));
}

const field = () => container.querySelector<HTMLInputElement>('input[aria-label="speech.blockTargetChars"]')!;
const toggle = () => click(container.querySelector<HTMLInputElement>('input[type="checkbox"][aria-describedby]')!);
function type(value: string) {
  const input = field();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  act(() => { input.dispatchEvent(new Event("input", { bubbles: true })); });
}

async function select(accept: string, selected = files, twice = false) {
  const input = container.querySelector<HTMLInputElement>(`input[accept="${accept}"]`)!;
  Object.defineProperty(input, "files", { configurable: true, value: selected });
  await act(async () => {
    input.dispatchEvent(new Event("change", { bubbles: true }));
    if (twice) input.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

it("assembles all seven sets of distinct labels with matching placeholders", () => {
  expect(LANGS).toHaveLength(7);
  const slots = (value: string) => value.match(/{{\w+}}/g)?.sort();
  for (const lang of LANGS) {
    const labels = additions[lang].speech;
    expect(Object.keys(labels).sort()).toEqual(Object.keys(additions.en.speech).sort());
    expect(bundles[lang].speech).toMatchObject(labels);
    for (const [key, value] of Object.entries(labels)) {
      expect(value.trim()).not.toBe("");
      const english = Reflect.get(additions.en.speech, key);
      expect(slots(value)).toEqual(slots(english));
      if (lang !== "en") expect(value).not.toBe(english);
    }
  }
});

it("only sends positive safe integers for enabled paragraph targets", () => {
  for (const value of ["", " ", "0", "-1", "1.5", "2e2", "abc", "9007199254740992"]) {
    expect(blockOptions({ enabled: true, value })).toBeNull();
    expect(blockOptions({ enabled: false, value })).toEqual({});
    expect(blockOptions({ enabled: true, value }, "lines")).toEqual({});
  }
  expect(blockOptions({ enabled: true, value: "9007199254740991" })).toEqual({ block_chars: Number.MAX_SAFE_INTEGER });
});

it("validates pasted text targets and restores them independently of files and books", async () => {
  await home();
  await toggle();
  type("150");
  await click(button("speech.way_text"));
  expect(field()).toBeNull();
  expect(container.textContent).toContain("speech.blockTargetCustom");
  await toggle();
  type("275");
  expect(JSON.parse(localStorage.getItem("speech.start.text.blockChars")!)).toEqual({ enabled: true, value: "275" });
  book();
  expect(field()).toBeNull();
  await toggle();
  type("350");
  await home();
  expect(field().value).toBe("150");
  await click(button("speech.way_text"));
  expect(field().value).toBe("275");
  const area = container.querySelector<HTMLTextAreaElement>('textarea[aria-label="speech.text"]')!;
  const text = "First paragraph.\n\nSecond paragraph.";
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, text);
  act(() => { area.dispatchEvent(new Event("input", { bubbles: true })); });
  type("0");
  expect(field().getAttribute("aria-invalid")).toBe("true");
  expect(container.textContent).toContain("speech.blockTargetInvalid");
  expect(button("speech.create").disabled).toBe(true);
  await click(button("speech.create"));
  expect(post).not.toHaveBeenCalled();
  type("250");
  reply({ project_id: "manual" });
  await click(button("speech.create"));
  expect(body(0)).toEqual({ text, voice: null, lang: "auto", engine: "higgs", split: "paragraphs", block_chars: 250 });
  expect(open).toHaveBeenCalledExactlyOnceWith("manual");
  expect(readBlockLimit("book")).toEqual({ enabled: true, value: "350" });
  await click(button("speech.way_more"));
  reply({ project_id: "corpus" });
  await click(button("speech.corpus"));
  expect(body(1)).not.toHaveProperty("block_chars");
});

it("ignores the text target outside paragraph mode and when disabled", async () => {
  await home();
  await click(button("speech.way_text"));
  await toggle();
  type("240");
  const split = container.querySelector('option[value="markers"]')!.closest("select")!;
  for (const mode of ["lines", "blank", "markers", "paragraphs"]) {
    act(() => { split.value = mode; split.dispatchEvent(new Event("change", { bubbles: true })); });
    if (mode === "paragraphs") {
      expect(field().value).toBe("240");
      await toggle();
    }
    expect(field()).toBeNull();
    reply({ project_id: mode });
    await click(button("speech.create"));
    const sent = body(post.mock.calls.length - 1);
    expect(sent.split).toBe(mode);
    expect(sent).not.toHaveProperty("block_chars");
  }
});

it("validates before selection, remembers the target and keeps file boundaries and line endings", async () => {
  await home();
  reply({ project_id: "default", project: {} });
  await select(".txt");
  expect(body(0)).toEqual({ files: sources, text: "", voice: null, lang: "auto", engine: "higgs", split: "paragraphs" });
  await toggle();
  for (const invalid of ["", "0", "3.5", "abc"]) {
    type(invalid);
    expect(field().getAttribute("aria-invalid")).toBe("true");
    expect(document.getElementById(field().getAttribute("aria-describedby")!)?.textContent).toContain("speech.blockTargetInvalid");
    expect(container.querySelector<HTMLButtonElement>('button[aria-label="r34import.chapters"]')!.disabled).toBe(true);
    expect(container.querySelector<HTMLButtonElement>('button[aria-label="r34import.separate"]')!.disabled).toBe(true);
  }
  type("100");
  act(() => root.render(null));
  await home();
  expect(field().value).toBe("100");
  reply({ project_id: "files", project: {} });
  await select(".txt", files, true);
  expect(body(1)).toEqual({ ...body(0), block_chars: 100 });
  expect(open).toHaveBeenLastCalledWith("files");
  await click(button("speech.way_more"));
  reply({ project_id: "corpus" });
  await click(button("speech.corpus"));
  expect(body(2)).toEqual({ text: "", voice: null, engine: "higgs", corpus: "ru_hard" });
  await click(button("speech.way_text"));
  reply({ project_id: "manual" });
  await click(button("speech.create"));
  expect(body(3)).not.toHaveProperty("block_chars");
  await click(button("speech.way_subs"));
  reply({ project_id: "subs" });
  await select(".srt,.vtt,.ass,.ssa", [new File(["subtitle"], "test.srt")]);
  expect(post.mock.calls[4][0]).toBe("/projects/from-subtitles");
  expect((post.mock.calls[4][1].body as FormData).has("block_chars")).toBe(false);
});

it("omits the target for whole fragments and when switched off", async () => {
  await home();
  await toggle();
  type("300");
  const split = container.querySelector("select")!;
  for (const mode of ["blank", "lines", "paragraphs"]) {
    act(() => { split.value = mode; split.dispatchEvent(new Event("change", { bubbles: true })); });
    if (mode === "paragraphs") await toggle();
    expect(field()).toBeNull();
    reply({ project_id: mode });
    await select(".txt");
    const sent = body(post.mock.calls.length - 1);
    expect(sent.split).toBe(mode);
    expect(sent).not.toHaveProperty("block_chars");
  }
});

it("reports corrupt or inaccessible storage without preventing a valid import", async () => {
  localStorage.setItem("speech.start.files.blockChars", "{");
  expect(readBlockLimit("files").storageError).toBe(true);
  vi.stubGlobal("localStorage", { getItem() { throw new Error("blocked"); }, setItem() { throw new Error("blocked"); } });
  await home();
  await toggle();
  type("300");
  expect(container.textContent).toContain("speech.blockTargetStorage");
  reply({ project_id: "ok" });
  await select(".txt");
  expect(body(0).block_chars).toBe(300);
});

it("does not create empty projects and retries failed imports with the same input", async () => {
  await home();
  await toggle();
  type("100");
  await select(".txt", [new File(["  "], "empty.txt")]);
  expect(container.textContent).toContain("speech.emptyImportFile");
  expect(post).not.toHaveBeenCalled();
  reply({ error: "bad_request", detail: "invalid target" }, 400);
  reply({ project_id: " " });
  post.mockRejectedValueOnce(new TypeError("offline"));
  for (let i = 0; i < 3; i++) {
    await select(".txt");
    expect(container.querySelector('[role="alert"]')).not.toBeNull();
    expect(open).not.toHaveBeenCalled();
    expect(field().value).toBe("100");
  }
  reply({ project_id: "retry" });
  await select(".txt");
  expect(open).toHaveBeenCalledExactlyOnceWith("retry");
});

it("locks a batch before consent, snapshots the target and voices each file once", async () => {
  platform = "macos-arm64";
  localStorage.setItem("speech.start.macEngine", "openrouter");
  await home();
  await toggle();
  type("300");
  consent.mockResolvedValueOnce(false);
  await select(".txt,.md");
  expect(consent).toHaveBeenCalledExactlyOnceWith("speech", "OpenRouter");
  expect(post).not.toHaveBeenCalled();
  let allow!: () => void;
  consent.mockReturnValueOnce(new Promise<boolean>(resolve => { allow = () => resolve(true); }));
  await select(".txt,.md", files, true);
  expect(consent).toHaveBeenCalledTimes(2);
  expect(post).not.toHaveBeenCalled();
  type("100");
  for (const id of ["one", "two"]) {
    reply({ project_id: id, project: {} });
    reply({ job_id: id });
  }
  await act(async () => { allow(); });
  expect(post.mock.calls.map(([route]) => route)).toEqual(["/projects", "/projects/one/synth", "/projects", "/projects/two/synth"]);
  for (const [i, source] of sources.entries()) {
    expect(body(i * 2)).toEqual({ name: source.name.slice(0, -4), text: source.text, voice: null, engine: "openrouter", lang: "auto", split: "paragraphs", block_chars: 300 });
  }
  expect(api.watchJob).toHaveBeenCalledTimes(2);
});

it("keeps independent batch statuses and skips synthesis on bad responses", async () => {
  await home();
  reply({});
  reply({ error: "bad_request", detail: "bad length" }, 400);
  reply({ project_id: "good" });
  reply({ job_id: "job" });
  await select(".txt,.md", [...files, new File(["ok"], "good.txt")]);
  expect(consent).not.toHaveBeenCalled();
  expect(body(0).engine).toBe("higgs");
  expect(body(0)).not.toHaveProperty("block_chars");
  expect(post.mock.calls.map(([route]) => route)).toEqual(["/projects", "/projects", "/projects", "/projects/good/synth"]);
  expect(container.querySelectorAll('[role="alert"]')).toHaveLength(2);
  expect(container.textContent).toContain("batch.done");
});

const route = "/projects/from-book";
it("rejects invalid targets and retries the same cached book after refusal, missing id and cancellation", async () => {
  book();
  await toggle();
  type("");
  expect(button("book.create").disabled).toBe(true);
  type("100");
  reply({ error: "book-refused", detail: "refused" }, 400);
  await click(button("book.create"));
  expect(container.textContent).toContain("refused");
  reply({ project_id: " " });
  await click(button("book.create"));
  expect(open).not.toHaveBeenCalled();
  const late = pending();
  await click(button("book.create"));
  const original = body(2, route);
  expect(original).toMatchObject({ block_chars: 100, id: preview.id, chapters: [{ index: 1, title: "First" }], summary_only: true });
  reply({ cancelled: true });
  await click(button("common.cancel"));
  expect(post.mock.calls[3][0]).toBe(`/books/imports/${operation(2)}/cancel`);
  expect(post.mock.calls[2][1].signal?.aborted).toBe(true);
  expect(field().value).toBe("100");
  const retry = pending();
  await click(button("book.create"));
  expect(operation(4)).not.toBe(operation(2));
  expect(body(4, route)).toEqual(original);
  await late({ project_id: "old" });
  expect(open).not.toHaveBeenCalled();
  await retry({ project_id: "new", extra: true });
  expect(open).toHaveBeenCalledExactlyOnceWith("new");
});

it.each([409, 404, 0])("retains a pending book submission on unconfirmed cancellation (%i)", async status => {
  book();
  const finish = pending();
  await click(button("book.create"));
  expect(body(0, route)).not.toHaveProperty("block_chars");
  if (status) reply({ error: "committing" }, status);
  else post.mockRejectedValueOnce(new TypeError("offline"));
  await click(button("common.cancel"));
  expect(container.textContent).toContain("book.cancelFailed");
  expect(post.mock.calls[0][1].signal?.aborted).toBe(false);
  await click(button("book.create"));
  expect(post).toHaveBeenCalledTimes(2);
  await finish({ project_id: "original" });
  expect(open).toHaveBeenCalledExactlyOnceWith("original");
});

it("discards stale counts even after reverting the target and applies the latest snapshot once", async () => {
  book("A");
  await toggle();
  type("100");
  flush.mockRejectedValueOnce(new Error("save failed"));
  await click(button("book.rebuild"));
  expect(container.textContent).toContain("save failed");
  expect(post).not.toHaveBeenCalled();
  const stale = pending();
  await click(button("book.rebuild"));
  expect(body(0, route)).toMatchObject({ dry_run: true, into: "A", block_chars: 100 });
  expect(field().closest("fieldset")?.disabled).toBe(false);
  type("300");
  type("100");
  await stale({ project_id: "A", stats });
  expect(button("book.rebuildApply")).toBeUndefined();
  reply({ project_id: "A" });
  await click(button("book.rebuild"));
  expect(button("book.rebuildApply")).toBeUndefined();
  reply({ project_id: "A", stats });
  await click(button("book.rebuild"));
  expect(button("book.rebuildApply")).toBeDefined();
  type("300");
  expect(button("book.rebuildApply")).toBeUndefined();
  reply({ project_id: "A", stats });
  await click(button("book.rebuild"));
  expect(open).not.toHaveBeenCalled();
  const counted = body(3, route);
  expect(counted).toMatchObject({ block_chars: 300, dry_run: true, summary_only: true });
  const finish = pending();
  const apply = button("book.rebuildApply");
  await act(async () => { apply.click(); apply.click(); });
  expect(field().closest("fieldset")?.disabled).toBe(true);
  expect(flush).toHaveBeenCalledTimes(6);
  expect(post).toHaveBeenCalledTimes(5);
  expect(new Set([0, 1, 2, 3, 4].map(operation)).size).toBe(5);
  expect(body(4, route)).toEqual({ ...counted, dry_run: false });
  await finish({ project_id: "A", stats, backup: "copy" });
  expect(open).toHaveBeenCalledExactlyOnceWith("A");
});
