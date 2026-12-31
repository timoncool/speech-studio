import type { ParseKeys, TypeOptions } from "i18next";
import { act, createElement, StrictMode, type ChangeEvent, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, expectTypeOf, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/fk008";
import { bundles, LANGS, type LocaleAdditions } from "../src/locales/additions";
import fk008 from "../src/locales/additions/fk008.json";
import fk054 from "../src/locales/additions/fk054.json";
import type { BookPreview } from "../src/lib/speech";

vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(),
  useEngines: () => [
    { id: "higgs", name: "Higgs", unavailable: null, needs_voice: false, languages: [] },
    { id: "qwen", name: "Qwen", unavailable: null, needs_voice: true, languages: [] },
  ],
}));
vi.mock("../src/components/speech/VoicePicker", () => ({
  default: ({ value, onChange, label }: { value: string | null; onChange: (voice: string) => void; label: string }) =>
    createElement("input", {
      "aria-label": label, value: value ?? "",
      onChange: (event: ChangeEvent<HTMLInputElement>) => onChange(event.target.value),
    }),
}));
vi.mock("../src/components/speech/PodcastWriter", () => ({ default: () => null }));
vi.mock("../src/components/speech/RenderLibrary", () => ({ default: () => null }));

vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
const { default: i18n } = await import("../src/lib/i18n");
await i18n.changeLanguage("ru");
const { api, BASE, WINDOW_ID } = await import("../src/lib/api");
const { speechApi } = await import("../src/lib/speech");
const { default: ProjectsHome } = await vi.importActual<{
  default: ComponentType<{ onOpen: (pid: string) => void }>;
}>("../src/components/speech/ProjectsHome");
vi.unstubAllGlobals();

const paths = [
  "speech.corpusSet", "speech.corpusSets.ru_hard", "speech.corpusSets.ru_acting",
  "speech.corpusSets.zh_acting", "speech.corpusSets.ru_prosody", "speech.corpusCheckHint",
  "speech.corpusProsodyHint", "speech.corpusMandarinHint", "speech.corpusMandarinHoldout",
  "speech.corpusMandarinHoldoutHint", "speech.corpusMandarinAsrHint",
] as const;
const dramaKeys = ["speech.corpusSets.ru_drama_ipa", "fk054.mode", "fk054.plain", "fk054.ipa",
  "fk054.compat", "fk054.platform", "fk054.invalid"] as const;
const existing = ["speech.corpus", "speech.corpusHint", "prefs.title", "prefs.sections.models", "settings.roleAsr", ...dramaKeys] as const;

describe("corpus translations", () => {
  it("extends the strict translation keys with the English tree", () => {
    expectTypeOf<LocaleAdditions["fk008"]>().toEqualTypeOf<typeof fk008.en>();
    expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
    expectTypeOf<(typeof paths)[number]>().toExtend<ParseKeys>();
    expectTypeOf<"speech.corpusSets.unknown">().not.toExtend<ParseKeys>();
    expect(LANGS).toEqual(["en", "ru", "zh", "es", "pt", "fr", "tr"]);
    expect(Object.keys(fk008).sort()).toEqual([...LANGS].sort());
    expect(Object.keys(fk054).sort()).toEqual([...LANGS].sort());
  });

  it.each(LANGS)("resolves all labels and the recognition path locally in %s", (lang) => {
    const t = i18n.getFixedT(lang);
    const { corpusSets, ...labels } = fk008[lang].speech;
    const entries = [
      ...Object.entries(labels).map(([key, value]) => [`speech.${key}`, value] as const),
      ...Object.entries(corpusSets).map(([key, value]) => [`speech.corpusSets.${key}`, value] as const),
    ];
    expect(Object.keys(fk008[lang])).toEqual(["speech"]);
    expect(entries.map(([key]) => key).sort()).toEqual([...paths].sort());
    const values = new Map<string, string>(entries);
    values.set("speech.corpusSets.ru_drama_ipa", fk054[lang].speech.corpusSets.ru_drama_ipa);
    for (const [key, value] of Object.entries(fk054[lang].fk054)) values.set("fk054." + key, value);
    const settings = t("prefs.title");
    const models = t("prefs.sections.models");
    const asr = t("settings.roleAsr");
    for (const key of [...paths, ...existing]) {
      const raw = i18n.getResource(lang, "t", key);
      expect(raw, key).toBeTypeOf("string");
      expect(raw.trim(), key).not.toBe("");
      expect(raw, key).not.toBe(key);
      expect(bundles[lang]).toHaveProperty(key, raw);
      if (values.has(key)) expect(raw).toBe(values.get(key));
      const result = t(key, { returnDetails: true, settings, models, asr });
      expect(result.usedLng).toBe(lang);
      expect(result.usedNS).toBe("t");
      expect(result.res).not.toMatch(/[{}]/);
      if (key === "speech.corpusMandarinAsrHint") {
        expect(raw.match(/{{\w+}}/g)?.sort()).toEqual(["{{asr}}", "{{models}}", "{{settings}}"]);
        expect(result.res).toBe(raw.replace("{{settings}}", settings).replace("{{models}}", models).replace("{{asr}}", asr));
        expect(result.res).toContain("CrisperWhisper");
      } else expect(result.res).toBe(raw);
    }
  });
});

const t = i18n.getFixedT("ru");
const request = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
const onOpen = vi.fn();
let root: Root;
let container: HTMLDivElement;

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<T>((accept, decline) => { resolve = accept; reject = decline; });
  return { promise, resolve, reject };
}

async function mount() {
  request.mockResolvedValueOnce(Response.json({ projects: [{ kind: "speech", pid: "old", name: "Recent", mtime: 1 }] }));
  await act(async () => { root.render(createElement(StrictMode, null, createElement(ProjectsHome, { onOpen }))); });
  expect(request).toHaveBeenCalledOnce();
  const [url, init] = request.mock.calls[0];
  expect(url).toBe(`${BASE}/projects`);
  expect(init.method ?? "GET").toBe("GET");
  expect(container.querySelector("li")!.textContent).toContain("Recent");
  request.mockClear();
}

function projectBody(index = 0) {
  const [url, init] = request.mock.calls[index];
  expect(url).toBe(`${BASE}/projects`);
  expect(init.method).toBe("POST");
  const headers = new Headers(init.headers);
  expect(headers.get("x-speech-window")).toBe(WINDOW_ID);
  expect(headers.has("x-book-import-id")).toBe(false);
  return JSON.parse(String(init.body));
}

function button(text: string) {
  return [...container.querySelectorAll("button")].find(element => element.textContent === text)!;
}
const select = () => container.querySelector<HTMLSelectElement>('[role="tabpanel"] select')!;
const checkbox = () => container.querySelector<HTMLInputElement>('[role="tabpanel"] input[type="checkbox"]');
const create = () => button(t("speech.corpus"));
const alert = () => container.querySelector('[role="alert"]');
function description(element: HTMLElement) {
  const id = element.getAttribute("aria-describedby");
  expect(id).toBeTruthy();
  const nodes = document.querySelectorAll(`[id="${id}"]`);
  expect(nodes).toHaveLength(1);
  return nodes[0].textContent;
}

async function click(element: HTMLElement) {
  await act(async () => { element.click(); });
}
function choose(value: string, element = select()) {
  act(() => {
    element.value = value;
    element.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
function typeText(element: HTMLInputElement | HTMLTextAreaElement, text: string) {
  Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!.call(element, text);
  act(() => { element.dispatchEvent(new Event("input", { bubbles: true })); });
}

describe("ProjectsHome phrase sets", () => {
  beforeEach(async () => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.stubGlobal("fetch", request.mockReset());
    vi.spyOn(api, "hwPresets").mockResolvedValue({
      presets: [], current: "local",
      hardware: { platform: "windows", gpuName: "", totalVramGb: 0, totalRamGb: 16, hasGpu: false, recommended: "local", reason: "" },
    });
    localStorage.removeItem("speech.start.way");
    onOpen.mockReset();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    await mount();
  });

  afterEach(async () => {
    await act(async () => { root.unmount(); });
    container.remove();
    localStorage.removeItem("speech.start.way");
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("describes only the current set, resets the holdout and makes no request while choosing", async () => {
    await click(button(t("speech.way_more")));
    expect(request).not.toHaveBeenCalled();
    const picker = select();
    expect(picker.closest("label")!.textContent).toContain(t("speech.corpusSet"));
    expect(picker.value).toBe("ru_hard");
    expect([...picker.options].map(option => option.value)).toEqual(["ru_hard", "ru_acting", "zh_acting", "ru_prosody", "ru_drama_ipa"]);
    expect([...picker.options].map(option => option.textContent)).toEqual([
      ...Object.values(fk008.ru.speech.corpusSets), fk054.ru.speech.corpusSets.ru_drama_ipa,
    ]);
    expect(description(picker)).toContain(t("speech.corpusHint"));
    expect(description(create())).toContain(t("speech.corpusCheckHint"));
    expect(checkbox()).toBeNull();
    choose("ru_prosody");
    expect(description(picker)).toContain(t("speech.corpusProsodyHint"));
    expect(container.textContent).not.toContain(t("speech.corpusHint"));
    expect(checkbox()).toBeNull();
    choose("zh_acting");
    expect(request).not.toHaveBeenCalled();
    expect(description(picker)).toContain(t("speech.corpusMandarinHint"));
    expect(description(picker)).toContain(t("speech.corpusMandarinAsrHint", {
      settings: t("prefs.title"), models: t("prefs.sections.models"), asr: t("settings.roleAsr"),
    }));
    expect(checkbox()!.checked).toBe(false);
    expect(checkbox()!.closest("label")!.textContent).toBe(t("speech.corpusMandarinHoldout"));
    expect(description(checkbox()!)).toBe(t("speech.corpusMandarinHoldoutHint"));
    await click(checkbox()!);
    expect(description(create())).toBe(t("speech.corpusMandarinHoldoutHint"));
    expect(request).not.toHaveBeenCalled();
    choose("ru_acting");
    expect(checkbox()).toBeNull();
    expect(container.textContent).not.toContain("CrisperWhisper");
    expect(container.textContent).not.toContain(t("speech.corpusHint"));
    expect(description(picker)).toContain(t("speech.corpusCheckHint"));
    choose("zh_acting");
    expect(checkbox()!.checked).toBe(false);
    expect(i18n.language).toBe("ru");
    expect(request).not.toHaveBeenCalled();
    expect(onOpen).not.toHaveBeenCalled();
  });

  it.each(["plain", "ipa", "compat"] as const)("checks Drama availability and submits only one %s trial", async mode => {
    await click(button(t("speech.way_more")));
    const status = () => Response.json({ components: [{ id: "drama3", dramaRuntime: {
      state: "confirmed", currentVersion: "1", expectedVersion: "1", ruIpa: true,
    } }] });
    // StrictMode runs the mount effect twice; confirmation must recheck the runtime once.
    request.mockResolvedValueOnce(status()).mockResolvedValueOnce(status());
    await act(async () => { choose("ru_drama_ipa"); });
    expect(select().value).toBe("ru_drama_ipa");
    expect(checkbox()).toBeNull();
    expect(container.textContent).not.toContain(t("speech.corpusCheckHint"));
    const modes = container.querySelectorAll<HTMLSelectElement>('[role="tabpanel"] select')[1];
    expect(modes.closest("label")!.textContent).toContain(t("fk054.mode"));
    expect(modes.value).toBe("plain");
    expect([...modes.options].map(option => [option.value, option.textContent])).toEqual([
      ["plain", t("fk054.plain")], ["ipa", t("fk054.ipa")], ["compat", t("fk054.compat")],
    ]);
    expect(description(modes)).toContain(t("fk054.platform"));
    expect(description(create())).toBe(description(modes));
    if (mode !== "plain") choose(mode, modes);
    expect(modes.value).toBe(mode);
    expect(request).toHaveBeenCalledTimes(2);
    expect(alert()).toBeNull();
    expect(create().disabled).toBe(false);
    const pending = deferred<Response>();
    request.mockResolvedValueOnce(status()).mockReturnValueOnce(pending.promise);
    await act(async () => { create().click(); create().click(); });
    expect(request).toHaveBeenCalledTimes(4);
    for (const [url, init] of request.mock.calls.slice(0, 3)) {
      expect(url).toBe(`${BASE}/setup/status?summary=1`);
      expect(init.method ?? "GET").toBe("GET");
    }
    expect(projectBody(3)).toEqual({
      corpus: "ru_drama_ipa", drama_ipa_mode: mode, name: fk054.ru.speech.corpusSets.ru_drama_ipa,
      key: expect.stringMatching(/\S/),
    });
    expect(select().disabled).toBe(true);
    expect(modes.disabled).toBe(true);
    expect(create().getAttribute("aria-disabled")).toBe("true");
    expect(onOpen).not.toHaveBeenCalled();
    await act(async () => { pending.resolve(Response.json({
      project_id: "trial", project: { settings: { drama_ipa_mode: mode } },
    })); });
    expect(alert()).toBeNull();
    expect(onOpen).toHaveBeenCalledExactlyOnceWith("trial");
    expect(request).toHaveBeenCalledTimes(4);
  });

  it.each(["ru_hard", "ru_acting", "zh_acting", "zh_acting_holdout", "ru_prosody"] as const)(
    "posts exactly one %s project on confirmation and opens only the successful result", async corpus => {
      await click(button(t("speech.way_more")));
      if (corpus === "zh_acting_holdout") {
        choose("zh_acting");
        await click(checkbox()!);
      } else if (corpus !== "ru_hard") choose(corpus);
      expect(request).not.toHaveBeenCalled();
      const pending = deferred<Response>();
      request.mockReturnValueOnce(pending.promise);
      const submit = create();
      await act(async () => { submit.click(); submit.click(); });
      expect(request).toHaveBeenCalledOnce();
      const name = corpus === "zh_acting_holdout" ? t("speech.corpusMandarinHoldout") : t(`speech.corpusSets.${corpus}`);
      expect(projectBody()).toEqual({ text: "", corpus, voice: null, engine: "higgs", ...(corpus === "ru_hard" ? {} : { name }) });
      expect(submit.disabled).toBe(true);
      expect(select().disabled).toBe(true);
      if (corpus.startsWith("zh_")) expect(checkbox()!.disabled).toBe(true);
      expect(onOpen).not.toHaveBeenCalled();
      await act(async () => { pending.resolve(Response.json({ project_id: "made", project: {} })); });
      expect(onOpen).toHaveBeenCalledExactlyOnceWith("made");
      expect(request).toHaveBeenCalledOnce();
    },
  );

  it("keeps the text draft, engine and voice, reports bad_project and retries only on request", async () => {
    const input = (label: string) => container.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)!;
    typeText(input(t("speech.name")), "Draft");
    typeText(container.querySelector("textarea")!, "Keep this");
    choose("qwen");
    typeText(input(t("speech.voice")), "selected");
    choose("lines", container.querySelectorAll("select")[1]);
    await click(button(t("speech.way_more")));
    choose("zh_acting");
    await click(checkbox()!);
    await click(button(t("speech.way_text")));
    expect(input(t("speech.name")).value).toBe("Draft");
    expect(container.querySelector("textarea")!.value).toBe("Keep this");
    expect(input(t("speech.voice")).value).toBe("selected");
    expect([...container.querySelectorAll("select")].map(el => el.value)).toEqual(["qwen", "lines", "auto"]);
    await click(button(t("speech.way_more")));
    expect(request).not.toHaveBeenCalled();
    request.mockResolvedValueOnce(Response.json({ error: "bad_project", detail: "Corpus disabled" }, { status: 400 }));
    await click(create());
    expect(request).toHaveBeenCalledOnce();
    expect(projectBody()).toEqual({
      text: "", corpus: "zh_acting_holdout", engine: "qwen", voice: "selected", name: t("speech.corpusMandarinHoldout"),
    });
    expect(alert()!.textContent).toBe("Corpus disabled");
    expect(onOpen).not.toHaveBeenCalled();
    expect(checkbox()!.checked).toBe(true);
    expect(create().disabled).toBe(false);
    const retry = deferred<Response>();
    request.mockReturnValueOnce(retry.promise);
    await click(create());
    expect(alert()).toBeNull();
    expect(projectBody(1)).toEqual(projectBody());
    await act(async () => { retry.resolve(Response.json({ project_id: "retry", project: {} })); });
    expect(onOpen).toHaveBeenCalledExactlyOnceWith("retry");
    expect(request).toHaveBeenCalledTimes(2);
  });

  it.each(["resolve", "reject"])("ignores a late %s after unmount during the next creation", async outcome => {
    await click(button(t("speech.way_more")));
    const late = deferred<Response>();
    request.mockReturnValueOnce(late.promise);
    await click(create());
    expect(request).toHaveBeenCalledOnce();
    await act(async () => { root.render(null); });
    request.mockClear();
    await mount();
    choose("ru_acting");
    const current = deferred<Response>();
    request.mockReturnValueOnce(current.promise);
    await click(create());
    await act(async () => {
      if (outcome === "resolve") late.resolve(Response.json({ project_id: "late", project: {} }));
      else late.reject(new Error("stale"));
    });
    expect(alert()).toBeNull();
    expect(create().disabled).toBe(true);
    expect(onOpen).not.toHaveBeenCalled();
    await act(async () => { current.resolve(Response.json({ project_id: "current", project: {} })); });
    expect(onOpen).toHaveBeenCalledExactlyOnceWith("current");
  });

  it.each(["reject", "resolve"])("ignores a late corpus %s and opens the imported package only on click", async outcome => {
    await click(button(t("speech.way_more")));
    const late = deferred<Response>();
    const pack = deferred<Response>();
    request.mockReturnValueOnce(late.promise).mockReturnValueOnce(pack.promise);
    await click(create());
    expect(projectBody().corpus).toBe("ru_hard");
    await click(button(t("speech.way_text")));
    await click(button(t("speech.way_more")));
    expect(request).toHaveBeenCalledOnce();
    const input = container.querySelector<HTMLInputElement>('input[accept=".speechproj"]')!;
    Object.defineProperty(input, "files", { value: [new File(["data"], "test.speechproj")] });
    act(() => { input.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(request.mock.calls[1][0]).toBe(`${BASE}/speechproj/import`);
    expect(create().disabled).toBe(true);
    if (outcome === "reject") {
      await act(async () => { late.reject(new Error("obsolete")); });
    }
    expect(alert()).toBeNull();
    expect(create().disabled).toBe(true);
    expect(onOpen).not.toHaveBeenCalled();
    request.mockResolvedValueOnce(Response.json({ projects: [{ kind: "speech", pid: "pack", name: "Imported", mtime: 2 }] }));
    await act(async () => { pack.resolve(Response.json({ project_id: "pack", voices_added: ["Alice", "Bob"] })); });
    expect(container.querySelector("li")!.textContent).toContain("Imported");
    if (outcome === "resolve") {
      await act(async () => { late.resolve(Response.json({ project_id: "obsolete", project: {} })); });
    }
    expect(alert()).toBeNull();
    expect(create().disabled).toBe(false);
    expect(container.querySelector('[role="status"]')!.textContent).toBe(t("fk017.imported", { n: "2" }));
    const open = button(t("fk017.open"));
    expect(open.disabled).toBe(false);
    expect(onOpen).not.toHaveBeenCalled();
    await click(open);
    expect(onOpen).toHaveBeenCalledExactlyOnceWith("pack");
  });

  it("isolates book previews and corpus creation across book, more and book again", async () => {
    const oldBook = deferred<BookPreview>();
    const newBook = deferred<BookPreview>();
    const preview = vi.spyOn(speechApi, "bookPreview").mockReturnValueOnce(oldBook.promise).mockReturnValueOnce(newBook.promise);
    const book: BookPreview = {
      id: "book", title: "Current", author: "Author", lang: "ru", cover: false, names: [],
      removed: { notes: 0, links: 0 }, chapters: [{ index: 0, title: "First", chars: 10, est_secs: 5, head: "Hi", skip: null }],
    };
    const chooseBook = (name: string) => {
      const input = container.querySelector<HTMLInputElement>('input[accept^=".epub"]')!;
      Object.defineProperty(input, "files", { value: [new File(["data"], name)] });
      act(() => { input.dispatchEvent(new Event("change", { bubbles: true })); });
    };
    await click(button(t("speech.way_book")));
    chooseBook("old.epub");
    await click(button(t("speech.way_more")));
    expect(preview.mock.calls[0][1]!.controller.signal.aborted).toBe(true);
    const corpus = deferred<Response>();
    request.mockReturnValueOnce(corpus.promise);
    await click(create());
    expect(projectBody().corpus).toBe("ru_hard");
    await click(button(t("speech.way_book")));
    chooseBook("new.epub");
    act(() => { preview.mock.calls[1][2]!(); });
    await act(async () => {
      oldBook.resolve({ ...book, title: "Old" });
      corpus.resolve(Response.json({ project_id: "obsolete", project: {} }));
    });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(container.querySelector('[role="status"]')!.textContent).toContain("new.epub");
    expect(container.textContent).toContain(t("book.processing"));
    expect(onOpen).not.toHaveBeenCalled();
    await act(async () => { newBook.resolve(book); });
    expect(container.querySelector<HTMLInputElement>('[role="dialog"] input')!.value).toBe(book.title);
    request.mockResolvedValueOnce(Response.json({ project_id: "imported" }));
    await click(button(t("book.create")));
    expect(request).toHaveBeenCalledTimes(2);
    const [url, init] = request.mock.calls[1];
    expect(url).toBe(`${BASE}/projects/from-book`);
    expect(new Headers(init.headers).has("x-book-import-id")).toBe(true);
    expect(JSON.parse(String(init.body))).toMatchObject({ id: book.id, summary_only: true });
    expect(onOpen).toHaveBeenCalledExactlyOnceWith("imported");
  });
});
