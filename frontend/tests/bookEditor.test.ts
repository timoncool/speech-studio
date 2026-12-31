import { act, createElement, type ComponentType, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { createRoot } from "react-dom/client";
import type { ParseKeys, TypeOptions } from "i18next";
import { beforeAll, expect, expectTypeOf, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/pr026";
import { bundles, LANGS, type Lang } from "../src/locales/additions";
import type { BookPreview } from "../src/lib/speech";

const editor = vi.hoisted(() => ({
  flushStrict: vi.fn<() => Promise<void>>(),
  reload: vi.fn(),
  clearHistory: vi.fn(),
  edit: vi.fn(),
  undo: vi.fn(),
  redo: vi.fn(),
  recorder: null as ReactNode,
  bookPicker: null as ReactNode,
  missing: false,
  project: {
    name: "Manuscript", book: { title: "Book" }, settings: { engine: "higgs" }, cast: {},
    chapters: [] as { id: string; title: string; blocks: { id: string; speaker: string; text: string; takes: [] }[] }[],
  },
  diagnosticActivity: { subscribe: vi.fn() },
}));
vi.mock("../src/lib/useSpeechProject", () => ({
  useSpeechProject: () => editor.missing ? { ...editor, project: null, error: "Deleted" } : editor,
}));
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({
  default: ({ engine }: { engine?: string }) => engine ? editor.recorder : editor.bookPicker,
}));
vi.mock("../src/components/speech/BlockRow", () => ({ default: () => null }));
vi.mock("../src/components/speech/OwnParams", () => ({ default: () => null }));
vi.mock("../src/components/speech/QualityReport", () => ({ default: () => null, QualityButton: () => null }));
vi.mock("../src/components/speech/Transport", () => ({ default: () => null }));
vi.mock("../src/components/speech/BlockDictation", () => ({
  default: ({ children }: { children: ReactNode }) => children,
}));

const keys = [
  "book.rebuildOpen", "listen.uploading", "book.processing", "jobs.cancelling", "jobs.state.cancelled",
  "common.cancel", "book.cancelFailed", "book.loadingChapter", "book.counting", "book.importing",
] as const;
type Key = (typeof keys)[number];
const book: BookPreview = {
  id: "preview", title: "Edited", lang: "en", author: "Author", cover: false,
  chapters: [{ index: 0, title: "One", chars: 7, head: "A page.", est_secs: 2, skip: null }],
  removed: { notes: 0, links: 0 }, names: [],
};
const stats = { kept: 2, added: 1, dropped: 0, dropped_voiced: 0 };

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}

function translation(data: typeof bundles, lang: Lang, key: Key) {
  let value: unknown = data[lang];
  for (const part of key.split(".")) {
    if (!value || typeof value !== "object" || !Object.hasOwn(value, part)) throw new Error(`${lang}:${key}`);
    value = Reflect.get(value, part);
  }
  if (typeof value !== "string" || !value.trim() || value.trim() === key || value === key.split(".").at(-1)
    || /[{}]|defaultValue/.test(value)) throw new Error(`${lang}:${key}`);
  return value;
}

it("requires each editor label in French even with English fallback and strict typing", () => {
  expect(LANGS).toEqual(["en", "ru", "zh", "es", "pt", "fr", "tr"]);
  expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
  expectTypeOf<Key>().toExtend<ParseKeys>();
  expectTypeOf<"book.missingEditorPhase">().not.toExtend<ParseKeys>();
  const copy = structuredClone(bundles);
  for (const lang of LANGS) {
    for (const key of keys) expect(translation(copy, lang, key)).not.toBe("");
  }
  if (!copy.fr.book || typeof copy.fr.book !== "object") throw new Error("fr:book");
  Reflect.deleteProperty(copy.fr.book, "processing");
  expect(() => translation(copy, "fr", "book.processing")).toThrow("fr:book.processing");
});

type Editor = ComponentType<{ pid: string; onBack: () => void }>;

let bridgeMessage: ((event: { data: string }) => Promise<void>) | undefined;
const replies: { id: string; error?: string; result?: unknown }[] = [];

async function agentCommand(command: string, args: Record<string, string | boolean>) {
  const { startBridge } = await import("../src/lib/mcpBridge");
  if (!bridgeMessage) {
    const { error, warn } = console;
    vi.stubGlobal("EventSource", class {
      set onmessage(handler: (event: { data: string }) => Promise<void>) { bridgeMessage = handler; }
    });
    try {
      startBridge();
    } finally {
      console.error = error;
      console.warn = warn;
    }
  }
  const send = bridgeMessage!;
  await send({ data: JSON.stringify({ window: 3 }) });
  const id = String(replies.length);
  await act(async () => {
    await send({ data: JSON.stringify({ window: 3, id, command, args }) });
  });
  const reply = replies.at(-1)!;
  expect(reply.id).toBe(id);
  if (reply.error) throw new Error(reply.error);
  expect(reply.result).toBeDefined();
}

async function agentClick(element: HTMLElement, target?: { text: string } | { ref: string }) {
  const { label } = await import("../src/lib/mcpBridge");
  // happy-dom has no layout; make the requested control visible to the real ui_click lookup.
  const rect = vi.spyOn(element, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 80, 20));
  try {
    const args = target ?? { text: label(element) };
    if ("text" in args) expect(args.text).not.toBe("");
    await agentCommand("click", args);
  } finally {
    rect.mockRestore();
  }
}

async function expectPrivateCancel(button: HTMLButtonElement) {
  const { bridgeError, label, readPage, SECRET } = await import("../src/lib/mcpBridge");
  expect(button.disabled).toBe(false);
  await vi.waitFor(() => expect(button.hasAttribute(SECRET)).toBe(true), { interval: 5 });
  const text = button.getAttribute("aria-label") ?? button.textContent!;
  expect(label(button)).toBe("");
  await expect(agentClick(button, { text })).rejects.toThrow(bridgeError("no_label").message);
  // Simulate a ref obtained before the button became private. Restore the
  // marker before dispatch so the bridge must recheck the actual element.
  const marker = button.getAttribute(SECRET)!;
  const rect = vi.spyOn(button, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 80, 20));
  let ref: string | undefined;
  try {
    button.removeAttribute(SECRET);
    const page = readPage();
    ref = button.getAttribute("role") === "tab" ? page.match(/^([a-z]\d+) tab /m)?.[1] : page.match(/^([a-z]\d+) button /m)?.[1];
    expect(ref).toBeDefined();
  } finally {
    button.setAttribute(SECRET, marker);
    rect.mockRestore();
  }
  await expect(agentClick(button, { ref: ref! })).rejects.toThrow(bridgeError("no_ref").message);
}

// A cold editor import can outlive the first test on a busy build machine.
// Finish it inside the setup budget, never while another test owns the mocks.
let ProjectEditor: Editor;
beforeAll(async () => {
  const startup = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
    if (url !== "/settings/ui-lang" || init?.method !== "PUT") throw new Error("Unexpected startup request");
    return new Response(null, { status: 204 });
  });
  try {
    ProjectEditor = (await vi.importActual<{ default: Editor }>("../src/components/speech/ProjectEditor")).default;
  } finally {
    startup.mockRestore();
  }
});

async function mount(lang: Lang, container: HTMLElement, root: ReturnType<typeof createRoot>) {
  const { default: i18n } = await import("../src/lib/i18n");
  await i18n.changeLanguage(lang);
  const fixed = i18n.getFixedT(lang);
  const label = (key: Key) => {
    const own = translation(bundles, lang, key);
    expect(i18n.getResource(lang, "t", key)).toBe(own);
    const result = fixed(key, { returnDetails: true });
    expect(result.usedLng).toBe(lang);
    expect(result.usedNS).toBe("t");
    expect(result.res).toBe(own);
    return result.res;
  };
  const client = await import("../src/lib/api");
  const { api, ApiError } = client;
  const revision = vi.spyOn(client, "projectRev").mockReturnValue(1);
  const { speechApi } = await import("../src/lib/speech");
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  const engines = await import("../src/lib/engines");
  vi.spyOn(engines, "useEngines").mockReturnValue([]);
  const voices = await import("../src/lib/voices");
  vi.spyOn(voices, "useVoices").mockReturnValue({ listing: null, error: null, reload: vi.fn(), patch: vi.fn() });
  const preview = vi.spyOn(speechApi, "bookPreview");
  const cancel = vi.spyOn(speechApi, "cancelBookImport");
  const submit = vi.spyOn(speechApi, "fromBook");
  const read = vi.spyOn(speechApi, "bookChapter");
  const onBack = vi.fn();
  const render = async (pid: string) => {
    await act(async () => { root.render(createElement(ProjectEditor, { pid, onBack })); });
  };
  await render("A");
  const find = (name: string, within = container) => [...within.querySelectorAll("button")]
    .find(element => (element.getAttribute("aria-label") ?? element.textContent) === name);
  const click = async (name: string, within = container) => {
    const button = find(name, within);
    expect(button, name).toBeDefined();
    await act(async () => { button!.click(); });
  };
  const choose = async (name: string) => {
    await click(fixed("nav.editorMore"));
    const input = container.querySelector<HTMLInputElement>('input[accept^=".epub"]')!;
    const opened = vi.fn();
    input.addEventListener("click", opened, { once: true });
    await click(label("book.rebuildOpen"));
    expect(opened).toHaveBeenCalledOnce();
    Object.defineProperty(input, "files", { value: [new File(["story"], name)], configurable: true });
    await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  };
  const status = (key: Key) => {
    const text = label(key);
    const node = [...container.querySelectorAll<HTMLElement>('[role="status"]')].find(element => element.textContent === text);
    expect(node, text).toBeDefined();
    return node!;
  };
  const unmountEditor = async () => { await act(async () => { root.render(null); }); };
  return { preview, cancel, submit, read, revision, render, unmountEditor, find, click, choose, label, status, fixed, ApiError, container, root, onBack };
}

async function withEditor(lang: Lang, test: (view: Awaited<ReturnType<typeof mount>>) => Promise<void>) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  const previous = document.documentElement.lang;
  editor.flushStrict.mockReset().mockResolvedValue(undefined);
  editor.reload.mockReset();
  editor.clearHistory.mockReset();
  editor.edit.mockReset();
  editor.undo.mockReset();
  editor.redo.mockReset();
  vi.stubGlobal("__APP_VERSION__", "0.0.0-test");
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
    if (url.endsWith("/mcp/window/result")) replies.push(JSON.parse(String(init?.body)));
    else if (url !== "/settings/ui-lang" && !url.endsWith("/mcp/window/focus")) throw new Error(`unexpected request: ${url}`);
    return new Response();
  }));
  try {
    await test(await mount(lang, container, root));
  } finally {
    act(() => root.unmount());
    editor.recorder = null;
    editor.bookPicker = null;
    editor.missing = false;
    container.remove();
    document.documentElement.lang = previous;
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
}

it.each(LANGS)("shows real %s labels from upload through cancellation, dry run and apply", async lang => {
  await withEditor(lang, async ({ preview, cancel, submit, read, choose, click, find, label, status, fixed, ApiError, container }) => {
    const upload = deferred<BookPreview>();
    preview.mockReturnValueOnce(upload.promise);
    const filename = "chapter-42.epub";
    await choose(filename);
    // In French, the editor's Undo and the book's Cancel are both named “Annuler”.
    const progress = (key: Key) => {
      const row = status(key).parentElement!;
      expect(row.textContent).toContain(filename);
      return row;
    };
    const cancelName = label("common.cancel");
    await expectPrivateCancel(find(cancelName, progress("listen.uploading"))!);
    const [, request, uploaded] = preview.mock.calls[0];
    act(() => { uploaded!(); });
    const processing = progress("book.processing");
    await expectPrivateCancel(find(cancelName, processing)!);
    expect(cancel).not.toHaveBeenCalled();
    const refusal = deferred<void>();
    cancel.mockReturnValueOnce(refusal.promise);
    await click(cancelName, processing);
    expect(cancel).toHaveBeenCalledWith(request!.id);
    expect(find(cancelName, progress("jobs.cancelling"))?.disabled).toBe(true);
    const reason = fixed("speech.changedElsewhere");
    await act(async () => { refusal.reject(new ApiError("book-import-committing", reason)); });
    const retry = progress("book.processing");
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(`${label("book.cancelFailed")}: ${reason}`);
    expect(find(cancelName, retry)?.disabled).toBe(false);
    cancel.mockResolvedValueOnce(undefined);
    await click(cancelName, retry);
    expect(find(cancelName, progress("jobs.state.cancelled"))).toBeUndefined();
    expect(request!.controller.signal.aborted).toBe(true);
    await act(async () => { upload.resolve(book); });
    expect(container.querySelector('[role="dialog"]')).toBeNull();

    preview.mockResolvedValueOnce(book);
    await choose(filename);
    const statuses = [...container.querySelectorAll('[role="status"]')].map(node => node.textContent);
    for (const key of ["listen.uploading", "book.processing", "jobs.cancelling", "jobs.state.cancelled"] as const) {
      expect(statuses).not.toContain(label(key));
    }
    const chapter = deferred<{ title: string; text: string }>();
    read.mockReturnValueOnce(chapter.promise);
    const selection = container.querySelector<HTMLInputElement>('[role="dialog"] li input[type="checkbox"]')!;
    await agentClick(selection);
    expect(selection.checked).toBe(false);
    await agentClick(selection);
    expect(selection.checked).toBe(true);
    await agentClick(find(fixed("book.editText"))!);
    await expectPrivateCancel(find(cancelName, status("book.loadingChapter").parentElement!)!);
    await act(async () => { chapter.resolve({ title: "One", text: "A page." }); });
    const count = deferred<{ project_id: string; stats: typeof stats }>();
    submit.mockReturnValueOnce(count.promise);
    await agentClick(find(fixed("book.rebuild"))!);
    const counting = status("book.counting").parentElement!;
    await expectPrivateCancel(find(cancelName, counting)!);
    expect(submit.mock.calls[0][0]).toMatchObject({ into: "A", dry_run: true, id: book.id, rev: 1 });
    await act(async () => { count.resolve({ project_id: "A", stats }); });
    expect(editor.reload).not.toHaveBeenCalled();
    const apply = deferred<{ project_id: string }>();
    submit.mockReturnValueOnce(apply.promise);
    await agentClick(find(fixed("book.rebuildApply"))!);
    const importing = status("book.importing").parentElement!;
    await expectPrivateCancel(find(cancelName, importing)!);
    expect(submit.mock.calls[1][0]).toMatchObject({ into: "A", dry_run: false, id: book.id, rev: 1 });
    expect(editor.reload).not.toHaveBeenCalled();
    await act(async () => { apply.resolve({ project_id: "A" }); });
    expect(editor.reload).toHaveBeenCalledOnce();
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(editor.flushStrict).toHaveBeenCalledTimes(4);
  });
});

it("keeps the same preview, draft and confirmed revision through interface language changes", async () => {
  await withEditor("en", async ({ preview, submit, cancel, choose, click, container }) => {
    const { default: i18n } = await import("../src/lib/i18n");
    const changeLanguage = async (language: Lang) => {
      await act(async () => { await i18n.changeLanguage(language); });
    };
    const parsing = deferred<BookPreview>();
    preview.mockReturnValueOnce(parsing.promise);
    cancel.mockResolvedValue(undefined);
    await choose("story.txt");
    const [, request, uploaded] = preview.mock.calls[0];
    await changeLanguage("fr");
    expect(container.textContent).toContain(i18n.t("listen.uploading"));
    act(() => { uploaded!(); });
    await changeLanguage("ru");
    expect(container.textContent).toContain(i18n.t("book.processing"));
    expect(cancel).not.toHaveBeenCalled();
    expect(preview).toHaveBeenCalledOnce();
    expect(request!.controller.signal.aborted).toBe(false);
    await act(async () => { parsing.resolve(book); });
    const draft = container.querySelector<HTMLInputElement>('[aria-labelledby="book-title"] input')!;
    expect(draft.value).toBe(book.title);
    await changeLanguage("es");
    expect(container.querySelector('[aria-labelledby="book-title"] input')).toBe(draft);
    const counting = deferred<{ project_id: string; stats: typeof stats }>();
    const applying = deferred<{ project_id: string }>();
    submit.mockReturnValueOnce(counting.promise).mockReturnValueOnce(applying.promise);
    await click(i18n.t("book.rebuild"));
    expect(submit.mock.calls[0][0]).toMatchObject({ id: book.id, into: "A", rev: 1, dry_run: true });
    await changeLanguage("pt");
    expect(submit.mock.calls[0][1]!.controller.signal.aborted).toBe(false);
    await act(async () => { counting.resolve({ project_id: "A", stats }); });
    await changeLanguage("zh");
    await click(i18n.t("book.rebuildApply"));
    expect(submit.mock.calls[1][0]).toMatchObject({ id: book.id, into: "A", rev: 1, dry_run: false });
    await changeLanguage("en");
    expect(submit.mock.calls[1][1]!.controller.signal.aborted).toBe(false);
    expect(cancel).not.toHaveBeenCalled();
    await act(async () => { applying.resolve({ project_id: "A" }); });
    expect(editor.reload).toHaveBeenCalledOnce();
    expect(container.querySelector("#book-title")).toBeNull();
  });
});

it("saves before each request and keeps the draft through failed saves and a failed apply", async () => {
  await withEditor("en", async ({ preview, submit, choose, click, fixed, container }) => {
    const initial = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(initial.promise);
    await choose("source.txt");
    expect(preview).not.toHaveBeenCalled();
    await act(async () => { initial.reject(new Error("editor save failed")); });
    expect(preview).not.toHaveBeenCalled();
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("editor save failed");
    preview.mockResolvedValueOnce(book);
    await choose("source.txt");
    const title = container.querySelector<HTMLInputElement>(`[aria-labelledby="book-title"] input[aria-label="${fixed("book.chapterTitle")}"]`)!;
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(title), "value")!.set!.call(title, "My title");
    act(() => { title.dispatchEvent(new Event("input", { bubbles: true })); });
    const count = fixed("book.rebuild");
    editor.flushStrict.mockRejectedValueOnce(new Error("count save failed"));
    await click(count);
    expect(submit).not.toHaveBeenCalled();
    submit.mockResolvedValueOnce({ project_id: "A", stats });
    await click(count);
    expect(submit.mock.calls[0][0].chapters[0].title).toBe("My title");
    const apply = fixed("book.rebuildApply");
    const saving = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(saving.promise);
    await click(apply);
    expect(submit).toHaveBeenCalledOnce();
    await act(async () => { saving.reject(new Error("apply save failed")); });
    expect(submit).toHaveBeenCalledOnce();
    expect(container.querySelector('[role="dialog"] [role="alert"]')?.textContent).toBe("apply save failed");
    submit.mockRejectedValueOnce(new Error("write refused"));
    await click(apply);
    expect(container.querySelector('[role="dialog"] [role="alert"]')?.textContent).toBe("write refused");
    expect(container.contains(title)).toBe(true);
    expect(title.value).toBe("My title");
    expect(editor.reload).not.toHaveBeenCalled();
    submit.mockResolvedValueOnce({ project_id: "A", stats });
    await click(apply);
    expect(submit.mock.calls[2][0].chapters[0].title).toBe("My title");
    expect(editor.reload).toHaveBeenCalledOnce();
  });
});

it("aborts an upload locally, supersedes the old file and ignores late answers after switching projects", async () => {
  await withEditor("en", async ({ preview, cancel, submit, choose, click, label, render, fixed, container }) => {
    const first = deferred<BookPreview>();
    preview.mockReturnValueOnce(first.promise);
    await choose("first.txt");
    await click(label("common.cancel"));
    expect(cancel).not.toHaveBeenCalled();
    expect(preview.mock.calls[0][1]!.controller.signal.aborted).toBe(true);
    await act(async () => { first.resolve(book); });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    const replaced = deferred<BookPreview>();
    const late = deferred<BookPreview>();
    preview.mockReturnValueOnce(replaced.promise).mockReturnValueOnce(late.promise);
    await choose("replaced.txt");
    await choose("later.txt");
    expect(preview.mock.calls[1][1]!.controller.signal.aborted).toBe(true);
    await act(async () => { replaced.resolve(book); });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    await render("B");
    await act(async () => { late.resolve(book); });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(container.textContent).not.toContain("later.txt");
    preview.mockResolvedValueOnce(book);
    await choose("new.txt");
    submit.mockResolvedValueOnce({ project_id: "B", stats });
    await click(fixed("book.rebuild"));
    expect(submit.mock.calls[0][0].into).toBe("B");
    const applying = deferred<{ project_id: string }>();
    submit.mockReturnValueOnce(applying.promise);
    await click(fixed("book.rebuildApply"));
    await render("C");
    await act(async () => { applying.resolve({ project_id: "B" }); });
    expect(editor.reload).not.toHaveBeenCalled();
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });
});

it.each(["listen.uploading", "book.processing"] as const)("keeps %s cancellable until the replacement save succeeds", async phase => {
  await withEditor("en", async ({ preview, cancel, choose, click, find, label, status, container }) => {
    const original = deferred<BookPreview>();
    preview.mockReturnValueOnce(original.promise);
    await choose("original.txt");
    const [, request, uploaded] = preview.mock.calls[0];
    if (phase === "book.processing") act(() => { uploaded!(); });
    const active = () => {
      const row = status(phase).parentElement!;
      expect(row.textContent).toContain("original.txt");
      expect(find(label("common.cancel"), row)?.disabled).toBe(false);
      expect(request!.controller.signal.aborted).toBe(false);
      expect(preview).toHaveBeenCalledOnce();
    };
    const failed = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(failed.promise);
    await choose("rejected.txt");
    active();
    await act(async () => { failed.reject(new Error("replacement save failed")); });
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("replacement save failed");
    active();
    const saving = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(saving.promise);
    await choose("next.txt");
    active();
    await choose("last.txt");
    active();
    const replacement = deferred<BookPreview>();
    preview.mockReturnValueOnce(replacement.promise);
    const cancellation = deferred<void>();
    if (phase === "book.processing") cancel.mockReturnValueOnce(cancellation.promise);
    await act(async () => { saving.resolve(); });
    if (phase === "book.processing") {
      expect(cancel).toHaveBeenCalledWith(request!.id);
      expect(preview).toHaveBeenCalledOnce();
      expect(request!.controller.signal.aborted).toBe(false);
      status("jobs.cancelling");
      await act(async () => { cancellation.resolve(); });
    }
    expect(request!.controller.signal.aborted).toBe(true);
    expect(preview).toHaveBeenCalledTimes(2);
    expect(preview.mock.calls[1][0].name).toBe("last.txt");
    await act(async () => { original.resolve(book); });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    const row = status("listen.uploading").parentElement!;
    expect(row.textContent).toContain("last.txt");
    await click(label("common.cancel"), row);
    expect(preview.mock.calls[1][1]!.controller.signal.aborted).toBe(true);
    expect(cancel).toHaveBeenCalledTimes(phase === "book.processing" ? 1 : 0);
    await act(async () => { replacement.resolve(book); });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });
});

it.each(["pending", "failed", "finished"])("retains the original processing request when a replacement save fails: %s", async stage => {
  await withEditor("en", async ({ preview, cancel, choose, click, label, status, container }) => {
    const original = deferred<BookPreview>();
    preview.mockReturnValueOnce(original.promise);
    await choose("original.txt");
    const [, request, uploaded] = preview.mock.calls[0];
    act(() => { uploaded!(); });
    const saving = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(saving.promise);
    await choose("other.txt");
    const stop = async () => {
      cancel.mockResolvedValueOnce(undefined);
      await click(label("common.cancel"), status("book.processing").parentElement!);
      expect(cancel).toHaveBeenCalledWith(request!.id);
      expect(request!.controller.signal.aborted).toBe(true);
    };
    if (stage === "pending") await stop();
    if (stage === "finished") {
      await act(async () => { original.resolve(book); });
      expect(container.querySelector('[role="dialog"]')).toBeNull();
    }
    await act(async () => { saving.reject(new Error("replacement save failed")); });
    if (stage === "failed") await stop();
    expect(preview).toHaveBeenCalledOnce();
    if (stage === "finished") {
      expect(container.querySelector('[role="dialog"][aria-labelledby="book-title"]')).not.toBeNull();
    } else {
      await act(async () => { original.resolve(book); });
      status("jobs.state.cancelled");
      expect(container.querySelector('[role="dialog"]')).toBeNull();
    }
  });
});

it.each(["save", "cancellation"])("opens the latest file when the first preview finishes during replacement %s", async stage => {
  await withEditor("en", async ({ preview, cancel, choose, status, container, ApiError }) => {
    const original = deferred<BookPreview>();
    const replacement = deferred<BookPreview>();
    preview.mockReturnValueOnce(original.promise).mockReturnValueOnce(replacement.promise);
    await choose("first.txt");
    const [, request, uploaded] = preview.mock.calls[0];
    act(() => { uploaded!(); });
    const saving = deferred<void>();
    const cancelling = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(saving.promise);
    await choose("second.txt");
    if (stage === "cancellation") {
      cancel.mockReturnValueOnce(cancelling.promise);
      await act(async () => { saving.resolve(); });
      expect(cancel).toHaveBeenCalledWith(request!.id);
      status("jobs.cancelling");
    }
    await act(async () => { original.resolve(book); });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    await choose("latest.txt");
    await act(async () => {
      if (stage === "save") saving.resolve();
      else cancelling.reject(new ApiError("book-import-committing", "Already committed"));
    });
    expect(cancel).toHaveBeenCalledTimes(stage === "save" ? 0 : 1);
    expect(preview).toHaveBeenCalledTimes(2);
    expect(preview.mock.calls[1][0].name).toBe("latest.txt");
    expect(status("listen.uploading").parentElement!.textContent).toContain("latest.txt");
    await act(async () => { replacement.resolve({ ...book, id: "latest", title: "Latest" }); });
    expect(container.querySelector<HTMLInputElement>('[role="dialog"] input')!.value).toBe("Latest");
  });
});

it.each(["accepted", "refused"])("requires a new save for the choice queued during %s cancellation", async result => {
  await withEditor("en", async ({ preview, cancel, choose, status, container, ApiError }) => {
    const first = deferred<BookPreview>();
    const cancellation = deferred<void>();
    preview.mockReturnValueOnce(first.promise);
    await choose("original.txt");
    const [, request, uploaded] = preview.mock.calls[0];
    act(() => { uploaded!(); });
    cancel.mockReturnValueOnce(cancellation.promise);
    await choose("second.txt");
    status("jobs.cancelling");
    expect(cancel).toHaveBeenCalledExactlyOnceWith(request!.id);
    const name = container.querySelector<HTMLInputElement>("main input")!;
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(name), "value")!.set!.call(name, "Unsaved edit");
    act(() => { name.dispatchEvent(new Event("input", { bubbles: true })); });
    expect(editor.edit).toHaveBeenCalled();
    const saving = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(saving.promise);
    await choose("latest.txt");
    expect(editor.flushStrict).toHaveBeenCalledTimes(2);
    await act(async () => {
      if (result === "accepted") cancellation.resolve();
      else cancellation.reject(new ApiError("book-import-committing", "Already committing"));
    });
    expect(editor.flushStrict).toHaveBeenCalledTimes(3);
    expect(preview).toHaveBeenCalledOnce();
    await act(async () => { saving.reject(new Error("latest save failed")); });
    expect(container.textContent).toContain("latest save failed");
    expect(preview).toHaveBeenCalledOnce();
    expect(request!.controller.signal.aborted).toBe(result === "accepted");
    if (result === "refused") {
      expect(status("book.processing").parentElement!.textContent).toContain("original.txt");
      cancel.mockResolvedValueOnce(undefined);
    }
    const retry = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(retry.promise);
    preview.mockResolvedValueOnce({ ...book, id: "latest", title: "Latest" });
    await choose("latest.txt");
    expect(preview).toHaveBeenCalledOnce();
    await act(async () => { retry.resolve(); });
    expect(editor.flushStrict).toHaveBeenCalledTimes(4);
    expect(preview).toHaveBeenCalledTimes(2);
    expect(preview.mock.calls[1][0].name).toBe("latest.txt");
    await act(async () => { first.resolve(book); });
    expect(container.querySelector<HTMLInputElement>('[role="dialog"] input')!.value).toBe("Latest");
  });
});

it.each(["accepted", "refused"])("rechecks edits made while the same replacement waits for %s cancellation", async result => {
  await withEditor("en", async ({ preview, cancel, choose, container, status, ApiError }) => {
    const parsing = deferred<BookPreview>();
    const acknowledgement = deferred<void>();
    preview.mockReturnValueOnce(parsing.promise);
    cancel.mockReturnValueOnce(acknowledgement.promise);
    await choose("first.txt");
    act(() => { preview.mock.calls[0][2]!(); });
    await choose("second.txt");
    status("jobs.cancelling");
    if (result === "refused") {
      await act(async () => { acknowledgement.reject(new ApiError("book-import-committing", "Committing")); });
      status("book.processing");
    }
    const name = container.querySelector<HTMLInputElement>("main input")!;
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(name), "value")!.set!.call(name, "Late edit");
    act(() => { name.dispatchEvent(new Event("input", { bubbles: true })); });
    expect(editor.edit).toHaveBeenCalled();
    const retry = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(retry.promise);
    await act(async () => {
      if (result === "accepted") acknowledgement.resolve();
      else parsing.resolve(book);
    });
    expect(editor.flushStrict).toHaveBeenCalledTimes(3);
    expect(preview).toHaveBeenCalledOnce();
    await act(async () => { retry.reject(new Error("Late save failed")); });
    expect(container.textContent).toContain("Late save failed");
    expect(preview).toHaveBeenCalledOnce();
    expect(cancel).toHaveBeenCalledOnce();
    if (result === "refused") {
      expect(container.querySelector<HTMLInputElement>('[aria-labelledby="book-title"] input')!.value).toBe(book.title);
    } else {
      await act(async () => { parsing.resolve(book); });
      expect(container.querySelector("#book-title")).toBeNull();
    }
  });
});

it("honours Back after a file selection supersedes an earlier pending Back", async () => {
  await withEditor("en", async ({ preview, choose, click, fixed, onBack, container }) => {
    const first = deferred<void>();
    const second = deferred<void>();
    const parsing = deferred<BookPreview>();
    editor.flushStrict.mockReturnValueOnce(first.promise);
    await click(fixed("speech.allProjects"));
    preview.mockReturnValueOnce(parsing.promise);
    await choose("new.txt");
    editor.flushStrict.mockReturnValueOnce(second.promise);
    await click(fixed("speech.allProjects"));
    await act(async () => { first.resolve(); });
    expect(onBack).not.toHaveBeenCalled();
    expect(editor.flushStrict).toHaveBeenCalledTimes(3);
    await act(async () => { parsing.resolve(book); });
    expect(container.querySelector("#book-title")).toBeNull();
    await act(async () => { second.resolve(); });
    expect(onBack).toHaveBeenCalledOnce();
    expect(container.querySelector("#book-title")).toBeNull();
  });
});

it.each(["saved", "failed", "replaced"])("holds a completed preview during the Back save: %s", async outcome => {
  await withEditor("en", async ({ preview, cancel, choose, click, fixed, container, onBack, status }) => {
    const first = deferred<BookPreview>();
    const saving = deferred<void>();
    preview.mockReturnValueOnce(first.promise);
    await choose("first.txt");
    act(() => { preview.mock.calls[0][2]!(); });
    status("book.processing");
    editor.flushStrict.mockReturnValueOnce(saving.promise);
    await click(fixed("speech.allProjects"));
    await act(async () => { first.resolve(book); });
    expect(container.querySelector("#book-title")).toBeNull();
    expect(onBack).not.toHaveBeenCalled();
    const next = deferred<BookPreview>();
    if (outcome === "replaced") {
      preview.mockReturnValueOnce(next.promise);
      await choose("second.txt");
      act(() => { preview.mock.calls[1][2]!(); });
    }
    await act(async () => {
      if (outcome === "failed") saving.reject(new Error("Cannot save before leaving"));
      else saving.resolve();
    });
    expect(onBack).toHaveBeenCalledTimes(outcome === "saved" ? 1 : 0);
    expect(cancel).not.toHaveBeenCalled();
    if (outcome === "saved") {
      expect(container.querySelector("#book-title")).toBeNull();
      return;
    }
    if (outcome === "replaced") {
      status("book.processing");
      expect(preview.mock.calls[1][1]!.controller.signal.aborted).toBe(false);
      await act(async () => { next.resolve({ ...book, id: "next", title: "Second" }); });
    } else {
      expect(container.textContent).toContain("Cannot save before leaving");
    }
    expect(container.querySelector<HTMLInputElement>('[aria-labelledby="book-title"] input')!.value)
      .toBe(outcome === "replaced" ? "Second" : book.title);
  });
});

it.each(["save", "upload", "processing", "replacement", "back", "dialog"])(
  "invalidates the book selection on deletion during %s even if the same project returns", async stage => {
    await withEditor("en", async ({ preview, cancel, choose, click, fixed, render, container, onBack }) => {
      const { PROJECT_CHANGED } = await import("../src/lib/mcpBridge");
      const deleted = (pid: string) => act(() => {
        window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
          detail: { changed: "project", deleted: true, pid, by: "window:other" },
        }));
      });
      const saving = deferred<void>();
      const parsing = deferred<BookPreview>();
      const acknowledgement = deferred<void>();
      if (stage === "save") editor.flushStrict.mockReturnValueOnce(saving.promise);
      else preview.mockReturnValueOnce(parsing.promise);
      cancel.mockReturnValueOnce(acknowledgement.promise);
      await choose("removed.txt");
      const request = preview.mock.calls[0]?.[1];
      if (stage !== "save" && stage !== "upload") act(() => { preview.mock.calls[0][2]!(); });
      deleted("other");
      expect(cancel).not.toHaveBeenCalled();
      if (stage !== "save") expect(request!.controller.signal.aborted).toBe(false);
      if (stage === "replacement") {
        await choose("queued.txt");
        expect(cancel).toHaveBeenCalledExactlyOnceWith(request!.id);
      } else if (stage === "back" || stage === "dialog") {
        if (stage === "back") {
          editor.flushStrict.mockReturnValueOnce(saving.promise);
          await click(fixed("speech.allProjects"));
        }
        await act(async () => { parsing.resolve(book); });
        expect(!!container.querySelector("#book-title")).toBe(stage === "dialog");
      }
      editor.missing = true;
      deleted("A");
      await render("A");
      expect(container.textContent).toContain("Deleted");
      if (stage === "processing" || stage === "replacement") {
        expect(cancel).toHaveBeenCalledExactlyOnceWith(request!.id);
        await act(async () => { acknowledgement.resolve(); });
      } else expect(cancel).not.toHaveBeenCalled();
      if (stage === "upload" || stage === "processing" || stage === "replacement") {
        expect(request!.controller.signal.aborted).toBe(true);
      }
      editor.missing = false;
      await render("A");
      await act(async () => {
        if (stage === "save") saving.resolve();
        if (stage === "back") saving.reject(new Error("Project gone"));
        if (stage !== "back" && stage !== "dialog") parsing.resolve(book);
      });
      expect(onBack).not.toHaveBeenCalled();
      expect(preview).toHaveBeenCalledTimes(stage === "save" ? 0 : 1);
      expect(container.querySelector("#book-title")).toBeNull();
      expect(container.textContent).not.toContain("removed.txt");
      preview.mockResolvedValueOnce({ ...book, id: "fresh", title: "Restored edition" });
      await choose("fresh.txt");
      expect(container.querySelector<HTMLInputElement>('[aria-labelledby="book-title"] input')!.value).toBe("Restored edition");
    });
  },
);

it.each(["accepted", "refused", "failed save"])("queues a restored project's choice behind the deleted selection: %s", async outcome => {
  await withEditor("en", async ({ preview, cancel, choose, render, status, container, ApiError }) => {
    const { PROJECT_CHANGED } = await import("../src/lib/mcpBridge");
    const parsing = deferred<BookPreview>();
    const cancellation = deferred<void>();
    preview.mockReturnValueOnce(parsing.promise).mockResolvedValueOnce({ ...book, id: "fresh", title: "New edition" });
    cancel.mockReturnValueOnce(cancellation.promise);
    await choose("removed.txt");
    const [, request, uploaded] = preview.mock.calls[0];
    act(() => { uploaded!(); });
    await choose("obsolete.txt");
    status("jobs.cancelling");
    editor.missing = true;
    act(() => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "A", deleted: true } }));
    });
    await render("A");
    expect(container.textContent).toContain("Deleted");
    editor.missing = false;
    await render("A");
    const saving = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(saving.promise);
    await choose("superseded.txt");
    await choose("fresh.txt");
    expect(editor.flushStrict).toHaveBeenCalledTimes(2);
    await act(async () => {
      if (outcome === "refused") cancellation.reject(new ApiError("book-import-committing", "Committing"));
      else cancellation.resolve();
    });
    expect(editor.flushStrict).toHaveBeenCalledTimes(3);
    expect(preview).toHaveBeenCalledOnce();
    await act(async () => {
      if (outcome === "failed save") saving.reject(new Error("Restored save failed"));
      else saving.resolve();
    });
    expect(cancel).toHaveBeenCalledExactlyOnceWith(request!.id);
    expect(preview).toHaveBeenCalledTimes(outcome === "accepted" ? 2 : 1);
    await act(async () => { parsing.resolve(book); });
    if (outcome === "failed save") {
      expect(container.textContent).toContain("Restored save failed");
      expect(container.querySelector("#book-title")).toBeNull();
      expect(preview).toHaveBeenCalledOnce();
    } else {
      expect(preview).toHaveBeenCalledTimes(2);
      expect(preview.mock.calls[1][0].name).toBe("fresh.txt");
      expect(container.querySelector<HTMLInputElement>('[role="dialog"] input')!.value).toBe("New edition");
    }
  });
});

it.each(["retry", "late reply"])("keeps cancellation accessible after deletion and refusal: %s", async resolution => {
  await withEditor("en", async ({ preview, cancel, choose, render, status, label, find, click, container, ApiError }) => {
    const { PROJECT_CHANGED } = await import("../src/lib/mcpBridge");
    const parsing = deferred<BookPreview>();
    preview.mockReturnValueOnce(parsing.promise);
    cancel.mockRejectedValueOnce(new ApiError("book-import-committing", "Committing"));
    await choose("removed.txt");
    const [, request, uploaded] = preview.mock.calls[0];
    act(() => { uploaded!(); });
    editor.missing = true;
    await act(async () => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "A", deleted: true } }));
    });
    await render("A");
    expect(container.textContent).toContain("Deleted");
    expect(container.textContent).toContain(label("book.cancelFailed"));
    const row = status("book.processing").parentElement!;
    await expectPrivateCancel(find(label("common.cancel"), row)!);
    expect(cancel).toHaveBeenCalledExactlyOnceWith(request!.id);
    expect(request!.controller.signal.aborted).toBe(false);
    if (resolution === "retry") {
      cancel.mockResolvedValueOnce(undefined);
      await click(label("common.cancel"), row);
      expect(cancel).toHaveBeenNthCalledWith(2, request!.id);
      expect(request!.controller.signal.aborted).toBe(true);
    }
    editor.missing = false;
    await render("A");
    await act(async () => { parsing.resolve(book); });
    expect(container.querySelector("#book-title")).toBeNull();
    expect(container.textContent).not.toContain("removed.txt");
    expect(editor.reload).not.toHaveBeenCalled();
  });
});

it.each(["back", "switch", "unmount"])("retires preview uploads and parsers exactly once on %s", async exit => {
  for (const phase of ["upload", "processing", "cancelling"]) {
    await withEditor("en", async ({ preview, cancel, choose, click, label, status, fixed, container, unmountEditor, render }) => {
      const parsing = deferred<BookPreview>();
      const acknowledgement = deferred<void>();
      preview.mockReturnValueOnce(parsing.promise);
      cancel.mockReturnValueOnce(acknowledgement.promise);
      await choose("old.txt");
      const [, request, uploaded] = preview.mock.calls[0];
      if (phase !== "upload") act(() => { uploaded!(); });
      if (phase === "cancelling") {
        await click(label("common.cancel"), status("book.processing").parentElement!);
        status("jobs.cancelling");
      }
      if (exit === "back") await click(fixed("speech.allProjects"));
      else if (exit === "switch") await render("B");
      else await unmountEditor();
      if (phase === "upload") expect(cancel).not.toHaveBeenCalled();
      else {
        expect(cancel).toHaveBeenCalledOnce();
        expect(cancel).toHaveBeenCalledWith(request!.id);
      }
      await act(async () => { acknowledgement.resolve(); });
      expect(request!.controller.signal.aborted).toBe(true);
      await act(async () => { parsing.resolve(book); });
      expect(container.querySelector('[role="dialog"]')).toBeNull();
      expect(container.textContent).not.toContain("old.txt");
      expect(editor.reload).not.toHaveBeenCalled();
    });
  }
});

it("does not rescan the page for unrelated updates and releases the book action observer", async () => {
  await withEditor("en", async ({ preview, submit, cancel, choose, click, fixed, label, status, unmountEditor }) => {
    const progress = document.createElement("div");
    document.body.appendChild(progress);
    const byId = vi.spyOn(document, "getElementById");
    const lists = vi.spyOn(document, "querySelectorAll");
    const update = async () => {
      byId.mockClear();
      lists.mockClear();
      progress.textContent += ".";
      await new Promise(resolve => window.setTimeout(resolve, 0));
      expect(byId).not.toHaveBeenCalledWith("speech-way-panel");
      expect(lists).not.toHaveBeenCalledWith('[role="tablist"]');
    };
    try {
      await update();
      preview.mockResolvedValueOnce(book);
      await choose("book.txt");
      const counting = deferred<{ project_id: string; stats: typeof stats }>();
      submit.mockReturnValueOnce(counting.promise);
      const observe = vi.spyOn(MutationObserver.prototype, "observe");
      const disconnect = vi.spyOn(MutationObserver.prototype, "disconnect");
      await click(fixed("book.rebuild"));
      const footer = status("book.counting").parentElement!;
      const index = observe.mock.calls.findIndex(([target]) => target === footer);
      expect(index).toBeGreaterThanOrEqual(0);
      const watcher = observe.mock.contexts[index];
      await expectPrivateCancel(footer.querySelector("button")!);
      await update();
      cancel.mockResolvedValueOnce(undefined);
      await click(label("common.cancel"), footer);
      await vi.waitFor(() => expect(disconnect.mock.contexts).toContain(watcher));
      await act(async () => { counting.resolve({ project_id: "A", stats }); });
      await unmountEditor();
      await update();
    } finally {
      progress.remove();
    }
  });
});

it("blocks agent palette navigation even when filtering and submitting in one command", async () => {
  await withEditor("en", async ({ root, preview, cancel, choose, fixed, container, status, onBack }) => {
    const { default: CommandPalette } = await import("../src/components/shell/CommandPalette");
    const { useCommands } = await import("../src/lib/commands");
      const navigate = vi.fn();
    const inspect = vi.fn();
    const listening = fixed("hotkeys.modeListening");
    function WindowWithPalette({ open }: { open: boolean }) {
      useCommands("book-test", [
        { id: "inspect", label: "Inspect draft", group: "Test", run: inspect },
        { id: "mode-listening", label: listening, group: "Test", run: navigate },
      ]);
      return createElement("div", null, createElement(ProjectEditor, { pid: "A", onBack }),
        open && createElement(CommandPalette, { onClose: vi.fn() }));
    }
    await act(async () => { root.render(createElement(WindowWithPalette, { open: false })); });
    const parsing = deferred<BookPreview>();
    preview.mockReturnValueOnce(parsing.promise);
    await choose("private.txt");
    const [, request, uploaded] = preview.mock.calls[0];
    act(() => { uploaded!(); });
    await act(async () => { root.render(createElement(WindowWithPalette, { open: true })); });
    const input = container.querySelector<HTMLInputElement>('[role="dialog"] input')!;
    vi.spyOn(input, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 120, 20));
    const text = fixed("palette.title");
    await agentCommand("type", { text, value: "Inspect draft" });
    await agentCommand("press_key", { key: "Enter" });
    expect(inspect).toHaveBeenCalledOnce();
    await agentCommand("type", { text, value: listening, submit: true });
    expect(container.querySelector('[role="option"][aria-selected="true"] span')?.textContent).toBe(listening);
    expect(navigate).not.toHaveBeenCalled();
    await agentCommand("press_key", { key: "Enter" });
    expect(navigate).not.toHaveBeenCalled();
    status("book.processing");
    expect(request!.controller.signal.aborted).toBe(false);
    expect(cancel).not.toHaveBeenCalled();
    act(() => { input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
    expect(navigate).toHaveBeenCalledOnce();
    await act(async () => { parsing.resolve(book); });
  });
});

it.each(["local", "another window"])("protects background palette navigation after a shortcut change: %s", async source => {
  await withEditor("en", async ({ root, preview, cancel, choose, container, onBack }) => {
    const { default: Hotkeys } = await import("../src/components/shell/Hotkeys");
    const { useCommands } = await import("../src/lib/commands");
    const { binding, setBinding, useShortcuts } = await import("../src/lib/shortcuts");
    const { bridgeError } = await import("../src/lib/mcpBridge");
    const { useTranslation } = await import("react-i18next");
    const { default: i18n } = await import("../src/lib/i18n");
      const navigate = vi.fn();
    function BackgroundWindow() {
      const { t } = useTranslation();
      const shortcuts = useShortcuts();
      const group = t("palette.groups.window");
      useCommands("background", [
        { id: "mode-listening", label: t("hotkeys.modeListening"), group, run: navigate },
        { id: "mode-live", label: t("hotkeys.modeLive"), group, run: navigate },
        { id: "new", label: t("nav.newTitle", { keys: shortcuts.new }), group, run: navigate },
      ]);
      return createElement("div", null, createElement(ProjectEditor, { pid: "A", onBack }), createElement(Hotkeys));
    }
    await act(async () => { root.render(createElement(BackgroundWindow)); });
    const parsing = deferred<BookPreview>();
    preview.mockReturnValueOnce(parsing.promise);
    cancel.mockResolvedValue(undefined);
    await choose("private.txt");
    const [, request, uploaded] = preview.mock.calls[0];
    act(() => { uploaded!(); });
    await act(async () => { await i18n.changeLanguage("fr"); });
    const focus = vi.spyOn(HTMLInputElement.prototype, "focus").mockImplementation(() => undefined);
    await agentCommand("press_key", { key: binding("palette") });
    expect(focus).toHaveBeenCalled();
    const option = (text: string) => [...container.querySelectorAll<HTMLElement>('[role="listbox"] [role="option"]')]
      .find(item => item.firstElementChild?.textContent === text)!;
    const listening = i18n.t("hotkeys.modeListening");
    for (const text of [listening, i18n.t("hotkeys.modeLive"), i18n.t("nav.newTitle", { keys: binding("new") })]) {
      const item = option(text);
      expect(item).toBeDefined();
      await expect(agentClick(item, { text })).rejects.toThrow(bridgeError("no_label").message);
    }
    expect(navigate).not.toHaveBeenCalled();
    expect(cancel).not.toHaveBeenCalled();
    expect(request!.controller.signal.aborted).toBe(false);
    act(() => { option(listening).click(); });
    expect(navigate).toHaveBeenCalledOnce();
    const original = binding("new");
    const stored = localStorage.getItem("speech-shortcuts");
    try {
      const changed = original === "Ctrl+Shift+N" ? "Ctrl+Alt+N" : "Ctrl+Shift+N";
      if (source === "local") act(() => { setBinding("new", changed); });
      else localStorage.setItem("speech-shortcuts", JSON.stringify({ new: changed }));
      expect(binding("new")).toBe(changed);
      focus.mockClear();
      await agentCommand("press_key", { key: binding("palette") });
      expect(focus).toHaveBeenCalled();
      const fresh = i18n.t("nav.newTitle", { keys: source === "local" ? changed : original });
      expect(option(fresh)).toBeDefined();
      await expect(agentClick(option(fresh), { text: fresh })).rejects.toThrow(bridgeError("no_label").message);
      const input = container.querySelector<HTMLInputElement>('[role="dialog"] input')!;
      vi.spyOn(input, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 120, 20));
      await agentCommand("type", { text: i18n.t("palette.title"), value: fresh, submit: true });
      expect(option(fresh).getAttribute("aria-selected")).toBe("true");
      await agentCommand("press_key", { key: "Enter" });
      expect(navigate).toHaveBeenCalledOnce();
      expect(cancel).not.toHaveBeenCalled();
      expect(request!.controller.signal.aborted).toBe(false);
      act(() => { option(fresh).click(); });
      expect(navigate).toHaveBeenCalledTimes(2);
    } finally {
      focus.mockRestore();
      if (source === "local") act(() => { setBinding("new", original); });
      if (stored === null) localStorage.removeItem("speech-shortcuts");
      else localStorage.setItem("speech-shortcuts", stored);
    }
    await act(async () => { parsing.resolve(book); });
  });
});

it("keeps a private preview attached across agent Back, mode switches and editor_open", async () => {
  await withEditor("en", async ({ root, preview, cancel, choose, find, fixed, click, status }) => {
    const { default: SpeechPage } = await import("../src/components/speech/SpeechPage");
    const { default: BridgeHost } = await import("../src/components/BridgeHost");
    const { useStore } = await import("../src/store");
    const { PROJECT_KEY } = await import("../src/lib/openProject");
    const { speechApi } = await import("../src/lib/speech");
    const previous = localStorage.getItem(PROJECT_KEY.speech);
    const listening = localStorage.getItem(PROJECT_KEY.listening);
    const { stage, mode } = useStore.getState();
    const projects = vi.spyOn(speechApi, "list").mockResolvedValue({
      projects: [{ pid: "B", name: "Other", kind: "speech", mtime: 0 }, { pid: "C", name: "Recording", kind: "listening", mtime: 0 }],
    });
    try {
      localStorage.setItem(PROJECT_KEY.speech, "A");
      await act(async () => {
        useStore.setState({ stage: "ready", mode: "speech" });
        root.render(createElement("div", null, createElement(SpeechPage), createElement(BridgeHost)));
      });
      const parsing = deferred<BookPreview>();
      preview.mockReturnValueOnce(parsing.promise);
      await choose("private.txt");
      const [, request, uploaded] = preview.mock.calls[0];
      const back = find(fixed("speech.allProjects"))!;
      await expectPrivateCancel(back);
      act(() => { uploaded!(); });
      await expectPrivateCancel(back);
      const rememberedMode = localStorage.getItem("speech-studio:mode");
      const changeMode = useStore.getState().setMode;
      await expect(agentCommand("navigate", { view: "listening" })).rejects.toThrow("A book operation is active");
      expect(useStore.getState().mode).toBe("speech");
      await expect(agentCommand("editor_open", { pid: "B" })).rejects.toThrow("A book operation is active");
      await expect(agentCommand("editor_open", { pid: "C" })).rejects.toThrow("A book operation is active");
      expect(projects).toHaveBeenCalled();
      expect(localStorage.getItem(PROJECT_KEY.speech)).toBe("A");
      expect(localStorage.getItem(PROJECT_KEY.listening)).toBe(listening);
      expect(localStorage.getItem("speech-studio:mode")).toBe(rememberedMode);
      expect(useStore.getState().setMode).toBe(changeMode);
      status("book.processing");
      expect(request!.controller.signal.aborted).toBe(false);
      expect(cancel).not.toHaveBeenCalled();
      cancel.mockResolvedValueOnce(undefined);
      await click(fixed("speech.allProjects"));
      expect(cancel).toHaveBeenCalledExactlyOnceWith(request!.id);
      expect(request!.controller.signal.aborted).toBe(true);
      await act(async () => { parsing.resolve(book); });
      expect(document.querySelector('[data-mcp-secret="book-cancel"]')).toBeNull();
      await agentCommand("navigate", { view: "listening" });
      expect(useStore.getState().mode).toBe("listening");
    } finally {
      act(() => {
        root.render(null);
        useStore.getState().setMode(mode);
        useStore.setState({ stage });
      });
      if (previous === null) localStorage.removeItem(PROJECT_KEY.speech);
      else localStorage.setItem(PROJECT_KEY.speech, previous);
    }
  });
});

it("keeps the old parser reachable and waits for it before starting the replacement after a refusal", async () => {
  await withEditor("en", async ({ preview, cancel, choose, label, status, ApiError, container, fixed }) => {
    const original = deferred<BookPreview>();
    const replacement = deferred<BookPreview>();
    preview.mockReturnValueOnce(original.promise).mockReturnValueOnce(replacement.promise);
    await choose("first.txt");
    const [, request, uploaded] = preview.mock.calls[0];
    act(() => { uploaded!(); });
    cancel.mockRejectedValueOnce(new ApiError("book-import-committing", "Already committing"));
    await choose("second.txt");
    expect(cancel).toHaveBeenCalledWith(request!.id);
    expect(request!.controller.signal.aborted).toBe(false);
    expect(preview).toHaveBeenCalledOnce();
    expect(status("book.processing").parentElement!.textContent).toContain("first.txt");
    expect(container.querySelector('[role="alert"]')?.textContent).toContain(label("book.cancelFailed"));
    await act(async () => { original.resolve(book); });
    expect(container.querySelector('[aria-labelledby="book-title"]')).toBeNull();
    expect(preview).toHaveBeenCalledTimes(2);
    expect(preview.mock.calls[1][0].name).toBe("second.txt");
    expect(preview.mock.calls[1][1]!.id).not.toBe(request!.id);
    expect(cancel).toHaveBeenCalledOnce();
    await act(async () => { replacement.resolve({ ...book, id: "second", chapters: [{ ...book.chapters[0], title: "Second edition" }] }); });
    const dialog = container.querySelector<HTMLElement>('[role="dialog"][aria-labelledby="book-title"]')!;
    expect(dialog).not.toBeNull();
    expect(dialog.querySelector<HTMLInputElement>(`input[aria-label="${fixed("book.chapterTitle")}"]`)!.value).toBe("Second edition");
    expect(preview).toHaveBeenCalledTimes(2);
  });
});

it("requires a fresh count if the confirmed revision changes before apply", async () => {
  await withEditor("en", async ({ revision, preview, submit, choose, click, fixed, container, ApiError }) => {
    preview.mockResolvedValueOnce(book);
    await choose("story.txt");
    submit.mockResolvedValueOnce({ project_id: "A", stats });
    await click(fixed("book.rebuild"));
    revision.mockReturnValue(2);
    await click(fixed("book.rebuildApply"));
    expect(submit).toHaveBeenCalledOnce();
    const alert = () => container.querySelector('[role="dialog"] [role="alert"]')?.textContent;
    expect(alert()).toBe(fixed("speech.changedElsewhere"));
    await click(fixed("book.rebuildBack"));
    submit.mockResolvedValueOnce({ project_id: "A", stats });
    await click(fixed("book.rebuild"));
    submit.mockRejectedValueOnce(new ApiError("project_changed", fixed("speech.changedElsewhere")));
    await click(fixed("book.rebuildApply"));
    expect(submit).toHaveBeenCalledTimes(3);
    expect(submit.mock.calls[2][0]).toMatchObject({ into: "A", dry_run: false, rev: 2 });
    expect(alert()).toBe(fixed("speech.changedElsewhere"));
    expect(editor.reload).not.toHaveBeenCalled();
    expect(editor.clearHistory).not.toHaveBeenCalled();
    await click(fixed("book.rebuildBack"));
    submit.mockResolvedValueOnce({ project_id: "A", stats }).mockResolvedValueOnce({ project_id: "A" });
    await click(fixed("book.rebuild"));
    await click(fixed("book.rebuildApply"));
    expect(editor.reload).toHaveBeenCalledOnce();
  });
});

it("sends the counted revision in the real editor POST and leaves unconditional requests unchanged", async () => {
  await withEditor("en", async ({ revision, preview, submit, choose, click, fixed, container }) => {
    const { speechApi } = await import("../src/lib/speech");
    const { WINDOW_ID } = await import("../src/lib/api");
    revision.mockReturnValue(23);
    preview.mockResolvedValueOnce(book);
    await choose("story.txt");
    const requests: RequestInit[] = [];
    const transport = vi.mocked(globalThis.fetch);
    const reply = (body: unknown, status: number) => transport.mockImplementationOnce(async (url, init) => {
      expect(String(url)).toMatch(/\/projects\/from-book$/);
      requests.push(init!);
      return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
    });
    reply({ project_id: "A", stats }, 200);
    await click(fixed("book.rebuild"));
    reply({ error: "project_changed", detail: fixed("speech.changedElsewhere") }, 409);
    await click(fixed("book.rebuildApply"));
    expect(requests).toHaveLength(2);
    for (const [index, request] of requests.entries()) {
      const headers = new Headers(request.headers);
      expect(headers.get("x-speech-window")).toBe(WINDOW_ID);
      expect(headers.get("x-book-import-id")).toBe(submit.mock.calls[index][1]!.id);
      expect(JSON.parse(String(request.body))).toMatchObject({
        id: book.id, into: "A", summary_only: true, dry_run: index === 0, rev: 23,
      });
    }
    expect(container.querySelector('[role="dialog"] [role="alert"]')?.textContent).toBe(fixed("speech.changedElsewhere"));
    expect(editor.reload).not.toHaveBeenCalled();
    expect(editor.clearHistory).not.toHaveBeenCalled();
    reply({ project_id: "A" }, 200);
    await speechApi.fromBook({ id: book.id, into: "A", voice: null, dry_run: false, chapters: [{ index: 0 }] });
    expect(JSON.parse(String(requests[2].body))).not.toHaveProperty("rev");
  });
});

it("never rebinds displayed counts when an apply is cancelled during the save barrier", async () => {
  await withEditor("en", async ({ revision, preview, submit, cancel, choose, click, fixed, label, status, container }) => {
    preview.mockResolvedValueOnce(book);
    await choose("story.txt");
    submit.mockResolvedValueOnce({ project_id: "A", stats });
    await click(fixed("book.rebuild"));
    const saving = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(saving.promise);
    await click(fixed("book.rebuildApply"));
    await click(label("common.cancel"), status("book.importing").parentElement!);
    status("jobs.state.cancelled");
    revision.mockReturnValue(2);
    await act(async () => { saving.resolve(); });
    await click(fixed("book.rebuildApply"));
    expect(submit).toHaveBeenCalledOnce();
    expect(cancel).not.toHaveBeenCalled();
    expect(container.querySelector('[role="dialog"] [role="alert"]')?.textContent).toBe(fixed("speech.changedElsewhere"));
    expect(editor.reload).not.toHaveBeenCalled();
  });
});

it.each(["count", "apply"])("lets agent Escape close Settings above a private %s, not the book", async stage => {
  await withEditor("en", async ({ root, onBack, preview, submit, cancel, choose, click, fixed, status, container }) => {
    const { useState } = await import("react");
    const { useBridgeCommand } = await import("../src/lib/mcpBridge");
    const { useEscapeLayer } = await import("../src/lib/escape");
      function Settings() {
      const [open, setOpen] = useState(false);
      useBridgeCommand("open_settings", () => { setOpen(true); return { open: "settings" }; });
      useEscapeLayer(() => setOpen(false), open);
      return open ? createElement("div", { id: "settings-layer", role: "dialog", "aria-modal": true }) : null;
    }
    await act(async () => {
      root.render(createElement("div", null, createElement(Settings), createElement(ProjectEditor, { pid: "A", onBack })));
    });
    preview.mockResolvedValueOnce(book);
    await choose("book.txt");
    const pending = deferred<{ project_id: string; stats: typeof stats }>();
    if (stage === "apply") submit.mockResolvedValueOnce({ project_id: "A", stats });
    submit.mockReturnValueOnce(pending.promise);
    await click(fixed("book.rebuild"));
    if (stage === "apply") await click(fixed("book.rebuildApply"));
    const request = submit.mock.calls.at(-1)![1]!;
    await agentCommand("open_settings", {});
    expect(container.querySelector("#settings-layer")).not.toBeNull();
    await agentCommand("press_key", { key: "Escape" });
    expect(container.querySelector("#settings-layer")).toBeNull();
    await agentCommand("press_key", { key: "Escape" });
    status(stage === "count" ? "book.counting" : "book.importing");
    expect(request.controller.signal.aborted).toBe(false);
    expect(cancel).not.toHaveBeenCalled();
    await act(async () => { pending.resolve({ project_id: "A", stats }); });
  });
});

it.each(["count", "chapter"])("lets agent Escape close the voice list without dropping the pending %s", async stage => {
  await withEditor("en", async ({ preview, submit, read, cancel, choose, click, fixed, status, container }) => {
    const { default: VoicePicker } = await vi.importActual<typeof import("../src/components/speech/VoicePicker")>(
      "../src/components/speech/VoicePicker",
    );
    editor.bookPicker = createElement(VoicePicker, { label: fixed("speech.voice"), value: null, onChange: vi.fn() });
    preview.mockResolvedValueOnce(book);
    await choose("book.txt");
    const count = deferred<{ project_id: string; stats: typeof stats }>();
    const chapter = deferred<{ title: string; text: string }>();
    submit.mockReturnValueOnce(count.promise);
    read.mockReturnValueOnce(chapter.promise);
    await click(fixed(stage === "count" ? "book.rebuild" : "book.editText"));
    const signal = stage === "count" ? submit.mock.calls[0][1]!.controller.signal : read.mock.calls[0][2]!;
    const picker = container.querySelector<HTMLInputElement>('[aria-labelledby="book-title"] [role="combobox"]')!;
    await agentClick(picker);
    const list = document.getElementById(picker.getAttribute("aria-controls")!);
    expect(list?.getAttribute("role")).toBe("listbox");
    expect(list?.parentElement).toBe(document.body);
    await agentCommand("press_key", { key: "Escape" });
    expect(list!.isConnected).toBe(false);
    expect(picker.getAttribute("aria-expanded")).toBe("false");
    await agentCommand("press_key", { key: "Escape" });
    status(stage === "count" ? "book.counting" : "book.loadingChapter");
    expect(signal.aborted).toBe(false);
    expect(cancel).not.toHaveBeenCalled();
    await act(async () => {
      if (stage === "count") count.resolve({ project_id: "A", stats });
      else chapter.resolve({ title: "One", text: "A page." });
    });
    await agentCommand("press_key", { key: "Escape" });
    expect(container.querySelector("#book-title")).toBeNull();
  });
});

it("keeps the draft and count UUID attached on Escape until explicit cancellation", async () => {
  await withEditor("en", async ({ preview, submit, cancel, choose, click, fixed, label, status, container }) => {
    preview.mockResolvedValueOnce(book);
    await choose("story.txt");
    const count = deferred<{ project_id: string; stats: typeof stats }>();
    submit.mockReturnValueOnce(count.promise);
    const saving = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(saving.promise);
    const escape = () => act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    await click(fixed("book.rebuild"));
    escape();
    status("book.counting");
    await act(async () => { saving.resolve(); });
    const request = submit.mock.calls[0][1]!;
    await agentCommand("press_key", { key: "Escape" });
    status("book.counting");
    expect(submit.mock.calls[0][1]!.id).toBe(request.id);
    expect(cancel).not.toHaveBeenCalled();
    escape();
    expect(request.controller.signal.aborted).toBe(false);
    const acknowledgement = deferred<void>();
    cancel.mockReturnValueOnce(acknowledgement.promise);
    await click(label("common.cancel"), status("book.counting").parentElement!);
    escape();
    status("jobs.cancelling");
    expect(cancel).toHaveBeenCalledExactlyOnceWith(request.id);
    await act(async () => { acknowledgement.resolve(); });
    expect(request.controller.signal.aborted).toBe(true);
    await act(async () => { count.resolve({ project_id: "A", stats }); });
    status("jobs.state.cancelled");
    escape();
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(editor.reload).not.toHaveBeenCalled();
  });
});

it("does not start a stale preview after the editor closes during the save", async () => {
  await withEditor("en", async ({ preview, choose, render }) => {
    const saving = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(saving.promise);
    await choose("first.txt");
    await render("B");
    await act(async () => { saving.resolve(); });
    expect(preview).not.toHaveBeenCalled();
  });
});

it("blocks agent cancellation on Projects Home during upload, processing and creation without blocking personal clicks", async () => {
  await withEditor("en", async ({ root, container, preview, submit, cancel, fixed, label, click, find, status }) => {
    const { speechApi } = await import("../src/lib/speech");
    const { PROJECT_KEY } = await import("../src/lib/openProject");
    const { default: SpeechPage } = await import("../src/components/speech/SpeechPage");
    const { default: BridgeHost } = await import("../src/components/BridgeHost");
    const { useStore } = await import("../src/store");
    const { stage, mode } = useStore.getState();
    const previous = localStorage.getItem(PROJECT_KEY.speech);
    const way = localStorage.getItem("speech.start.way");
    vi.spyOn(speechApi, "list").mockResolvedValue({ projects: [] });
    try {
      localStorage.removeItem(PROJECT_KEY.speech);
      localStorage.setItem("speech.start.way", "book");
      await act(async () => {
        useStore.setState({ stage: "ready", mode: "speech" });
        root.render(createElement("div", null, createElement(SpeechPage), createElement(BridgeHost)));
      });
      const panel = container.querySelector<HTMLElement>("#speech-way-panel")!;
      const input = panel.querySelector<HTMLInputElement>('input[type="file"]')!;
      const upload = deferred<BookPreview>();
      preview.mockReturnValueOnce(upload.promise);
      Object.defineProperty(input, "files", { value: [new File(["story"], "source.txt")], configurable: true });
      await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
      const attempt = async (within: HTMLElement) => {
        const button = find(label("common.cancel"), within)!;
        await expectPrivateCancel(button);
        expect(cancel).not.toHaveBeenCalled();
      };
      const tab = container.querySelector<HTMLButtonElement>("#speech-way-text")!;
      const guardHome = async () => {
        await attempt(panel);
        await expectPrivateCancel(tab);
        await expect(agentCommand("navigate", { view: "listening" })).rejects.toThrow("A book operation is active");
        expect(useStore.getState().mode).toBe("speech");
        expect(panel.getAttribute("aria-labelledby")).toBe("speech-way-book");
      };
      await guardHome();
      expect(preview.mock.calls[0][1]!.controller.signal.aborted).toBe(false);
      act(() => { preview.mock.calls[0][2]!(); });
      await guardHome();
      expect(preview.mock.calls[0][1]!.controller.signal.aborted).toBe(false);
      await act(async () => { upload.resolve(book); });
      const creating = deferred<{ project_id: string }>();
      submit.mockReturnValueOnce(creating.promise);
      await agentClick(find(fixed("book.create"))!);
      const footer = status("book.importing").parentElement!;
      await attempt(footer);
      const request = submit.mock.calls[0][1]!;
      const draft = container.querySelector<HTMLInputElement>('[role="dialog"] input')!;
      expect(draft.value).toBe(book.title);
      await agentCommand("press_key", { key: "Escape" });
      expect(container.querySelector('[role="dialog"] input')).toBe(draft);
      expect(draft.value).toBe(book.title);
      expect(status("book.importing").parentElement).toBe(footer);
      expect(submit).toHaveBeenCalledOnce();
      expect(submit.mock.calls[0][1]!.id).toBe(request.id);
      expect(cancel).not.toHaveBeenCalled();
      expect(request.controller.signal.aborted).toBe(false);
      cancel.mockResolvedValueOnce(undefined);
      await click(label("common.cancel"), footer);
      expect(cancel).toHaveBeenCalledWith(request.id);
      expect(request.controller.signal.aborted).toBe(true);
      await act(async () => { creating.resolve({ project_id: "unused" }); });
      status("jobs.state.cancelled");
      const retry = deferred<{ project_id: string }>();
      submit.mockReturnValueOnce(retry.promise);
      await agentClick(find(fixed("book.create"), footer)!);
      expect(submit).toHaveBeenCalledTimes(2);
      expect(submit.mock.calls[1][1]!.id).not.toBe(request.id);
      await expectPrivateCancel(find(label("common.cancel"), footer)!);
      await act(async () => { retry.reject(new Error("write refused")); });
      expect(footer.querySelector('[role="alert"]')?.textContent).toBe("write refused");
      const dialog = container.querySelector<HTMLElement>('[role="dialog"][aria-labelledby="book-title"]')!;
      await agentClick(find(fixed("a11y.close"), dialog)!);
      expect(container.contains(dialog)).toBe(false);
      await vi.waitFor(() => expect(tab.hasAttribute("data-mcp-secret")).toBe(false));
      await agentClick(tab);
      expect(panel.getAttribute("aria-labelledby")).toBe("speech-way-text");
    } finally {
      act(() => { useStore.setState({ stage, mode }); });
      if (previous === null) localStorage.removeItem(PROJECT_KEY.speech);
      else localStorage.setItem(PROJECT_KEY.speech, previous);
      if (way === null) localStorage.removeItem("speech.start.way");
      else localStorage.setItem("speech.start.way", way);
    }
  });
});

it("leaves an open recorder portal interactive when a slow book preview arrives", async () => {
  const stop = vi.fn();
  const portal = document.createElement("div");
  document.body.appendChild(portal);
  try {
    await withEditor("en", async ({ preview, choose, render, container }) => {
      const upload = deferred<BookPreview>();
      preview.mockReturnValueOnce(upload.promise);
      await choose("slow.txt");
      editor.recorder = createPortal(createElement("button", { onClick: stop }, "Stop"), portal);
      await render("A");
      const button = portal.querySelector("button")!;
      await act(async () => { upload.resolve(book); });
      expect(container.querySelector("main")?.hasAttribute("inert")).toBe(true);
      expect(portal.contains(button)).toBe(true);
      act(() => { button.click(); });
      expect(stop).toHaveBeenCalledOnce();
    });
  } finally {
    portal.remove();
  }
});

it.each(["detached", "cancelled"])("checks for a late own publication after reopening the editor: %s", async scenario => {
  await withEditor("en", async ({ preview, submit, cancel, choose, click, fixed, label, status, unmountEditor, render }) => {
    const { WINDOW_ID } = await import("../src/lib/api");
    const { PROJECT_CHANGED } = await import("../src/lib/mcpBridge");
    const pid = "reopened";
    await render(pid);
    preview.mockResolvedValueOnce(book);
    await choose("edited.txt");
    const applying = deferred<{ project_id: string }>();
    submit.mockResolvedValueOnce({ project_id: pid, stats }).mockReturnValueOnce(applying.promise);
    await click(fixed("book.rebuild"));
    await click(fixed("book.rebuildApply"));
    if (scenario === "cancelled") {
      cancel.mockResolvedValueOnce(undefined);
      await click(label("common.cancel"));
      status("jobs.state.cancelled");
    }
    await unmountEditor();
    expect(submit.mock.calls[1][1]!.controller.signal.aborted).toBe(true);
    await render(pid);
    expect(editor.reload).not.toHaveBeenCalled();
    const publish = () => act(() => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
        detail: { changed: "project", pid, rev: 5, by: `window:${WINDOW_ID}`, job: false },
      }));
    });
    publish();
    await act(async () => { applying.resolve({ project_id: pid }); });
    publish();
    const expected = scenario === "detached" ? 1 : 0;
    expect(editor.clearHistory).toHaveBeenCalledTimes(expected);
    expect(editor.reload).toHaveBeenCalledTimes(expected);
  });
});

it("keeps an apply attached through Escape and blocks stale editor writes until reconciliation", async () => {
  await withEditor("en", async ({ preview, submit, cancel, choose, click, fixed, label, status, container, ApiError }) => {
    preview.mockResolvedValueOnce(book);
    await choose("story.txt");
    const applying = deferred<{ project_id: string }>();
    submit.mockResolvedValueOnce({ project_id: "A", stats }).mockReturnValueOnce(applying.promise);
    await click(fixed("book.rebuild"));
    await click(fixed("book.rebuildApply"));
    const request = submit.mock.calls[1][1]!;
    const key = (key: string, ctrlKey = false) => act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key, ctrlKey, bubbles: true }));
    });
    await agentCommand("press_key", { key: "Escape" });
    status("book.importing");
    expect(cancel).not.toHaveBeenCalled();
    expect(submit.mock.calls[1][1]!.id).toBe(request.id);
    key("Escape");
    status("book.importing");
    expect(request.controller.signal.aborted).toBe(false);
    expect(container.querySelector("main")?.hasAttribute("inert")).toBe(true);
    key("z", true);
    key("y", true);
    expect(editor.undo).not.toHaveBeenCalled();
    expect(editor.redo).not.toHaveBeenCalled();
    const name = container.querySelector<HTMLInputElement>("main input")!;
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(name), "value")!.set!.call(name, "Late edit");
    act(() => { name.dispatchEvent(new Event("input", { bubbles: true })); });
    expect(editor.edit).not.toHaveBeenCalled();
    const refusal = deferred<void>();
    cancel.mockReturnValueOnce(refusal.promise);
    await click(label("common.cancel"));
    key("Escape");
    status("jobs.cancelling");
    await act(async () => { refusal.reject(new ApiError("book-import-committing", "committing")); });
    key("Escape");
    expect(request.controller.signal.aborted).toBe(false);
    expect(editor.reload).not.toHaveBeenCalled();
    await act(async () => { applying.resolve({ project_id: "A" }); });
    expect(editor.clearHistory).toHaveBeenCalledOnce();
    expect(editor.reload).toHaveBeenCalledOnce();
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(container.querySelector("main")?.hasAttribute("inert")).toBe(false);
    key("z", true);
    expect(editor.undo).toHaveBeenCalledOnce();
  });
});

it("reconciles a published rebuild on close even if its HTTP reply was lost", async () => {
  await withEditor("en", async ({ preview, submit, choose, click, fixed, container, ApiError }) => {
    const { WINDOW_ID } = await import("../src/lib/api");
    const { PROJECT_CHANGED } = await import("../src/lib/mcpBridge");
    preview.mockResolvedValueOnce(book);
    await choose("story.txt");
    const applying = deferred<{ project_id: string }>();
    submit.mockResolvedValueOnce({ project_id: "A", stats }).mockReturnValueOnce(applying.promise);
    await click(fixed("book.rebuild"));
    await click(fixed("book.rebuildApply"));
    await act(async () => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
        detail: { changed: "project", pid: "A", rev: 2, by: `window:${WINDOW_ID}`, job: false },
      }));
      applying.reject(new ApiError("network", ""));
    });
    expect(container.querySelector('[role="dialog"] [role="alert"]')).not.toBeNull();
    expect(editor.reload).not.toHaveBeenCalled();
    act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(editor.clearHistory).toHaveBeenCalledOnce();
    expect(editor.reload).toHaveBeenCalledOnce();
  });
});

it.each(["project_changed", "book-refused", "book-invalid-selection", "invalid_revision", "forbidden"])(
  "does not reconcile an unrelated own save after the server refuses apply with %s", async code => {
    await withEditor("en", async ({ preview, submit, choose, click, fixed, container, ApiError, render, unmountEditor }) => {
      const { WINDOW_ID } = await import("../src/lib/api");
      const { PROJECT_CHANGED } = await import("../src/lib/mcpBridge");
      const pid = "refused";
      await render(pid);
      preview.mockResolvedValueOnce(book);
      await choose("story.txt");
      submit.mockResolvedValueOnce({ project_id: pid, stats }).mockRejectedValueOnce(new ApiError(code, "Not saved"));
      await click(fixed("book.rebuild"));
      await click(fixed("book.rebuildApply"));
      expect(container.querySelector('[role="dialog"] [role="alert"]')?.textContent).toBe("Not saved");
      if (code === "book-refused") await agentCommand("press_key", { key: "Escape" });
      else await click(fixed("a11y.close"), container.querySelector<HTMLElement>('[role="dialog"]')!);
      expect(container.querySelector('[role="dialog"]')).toBeNull();
      const ownSave = (rev: number) => act(() => {
        window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
          detail: { changed: "project", pid, rev, by: `window:${WINDOW_ID}`, job: false },
        }));
      });
      ownSave(2);
      expect(editor.reload).not.toHaveBeenCalled();
      expect(editor.clearHistory).not.toHaveBeenCalled();
      await unmountEditor();
      await render(pid);
      ownSave(3);
      expect(editor.reload).not.toHaveBeenCalled();
      expect(editor.clearHistory).not.toHaveBeenCalled();
    });
  },
);

it.each(["close", "chapter", "recount", "cancel retry", "rejected retry"])("reconciles a delayed publication after a lost apply reply and %s", async stage => {
  await withEditor("en", async ({ preview, read, submit, cancel, choose, click, fixed, label, status, container, ApiError }) => {
    const { WINDOW_ID } = await import("../src/lib/api");
    const { PROJECT_CHANGED } = await import("../src/lib/mcpBridge");
    preview.mockResolvedValueOnce(book);
    await choose("story.txt");
    submit.mockResolvedValueOnce({ project_id: "A", stats }).mockRejectedValueOnce(new ApiError("network", ""));
    await click(fixed("book.rebuild"));
    await click(fixed("book.rebuildApply"));
    expect(container.querySelector('[role="dialog"] [role="alert"]')).not.toBeNull();
    if (stage === "chapter") {
      read.mockResolvedValueOnce({ title: "One", text: "A page." });
      await click(fixed("book.editText"));
      expect(container.querySelector<HTMLTextAreaElement>('[role="dialog"] textarea')?.value).toBe("A page.");
    } else if (stage === "recount") {
      await click(fixed("book.rebuildBack"));
      submit.mockResolvedValueOnce({ project_id: "A", stats });
      await click(fixed("book.rebuild"));
      expect(submit.mock.calls[2][0].dry_run).toBe(true);
    } else if (stage === "rejected retry") {
      submit.mockRejectedValueOnce(new ApiError("project_changed", "Retry refused"));
      await click(fixed("book.rebuildApply"));
      expect(container.querySelector('[role="dialog"] [role="alert"]')?.textContent).toBe("Retry refused");
    } else if (stage === "cancel retry") {
      const retry = deferred<{ project_id: string }>();
      submit.mockReturnValueOnce(retry.promise);
      await click(fixed("book.rebuildApply"));
      cancel.mockResolvedValueOnce(undefined);
      await click(label("common.cancel"));
      status("jobs.state.cancelled");
      await act(async () => { retry.resolve({ project_id: "A" }); });
    }
    if (stage !== "close" && stage !== "rejected retry") expect(container.querySelector('[role="dialog"] [role="alert"]')).toBeNull();
    act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    const publish = (pid: string, job: boolean) => act(() => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
        detail: { changed: "project", pid, rev: 3, by: `window:${WINDOW_ID}`, job },
      }));
    });
    publish("B", false);
    publish("A", true);
    expect(editor.reload).not.toHaveBeenCalled();
    publish("A", false);
    publish("A", false);
    expect(editor.clearHistory).toHaveBeenCalledOnce();
    expect(editor.reload).toHaveBeenCalledOnce();
  });
});

it.each(["success", "cancel", "lost reply"])("hands publication tracking to a new preview after a failed apply: %s", async outcome => {
  await withEditor("en", async ({ preview, submit, cancel, choose, click, fixed, label, status, container, ApiError }) => {
    const { WINDOW_ID } = await import("../src/lib/api");
    const { PROJECT_CHANGED } = await import("../src/lib/mcpBridge");
    const publish = () => act(() => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
        detail: { changed: "project", pid: "A", rev: 4, by: `window:${WINDOW_ID}`, job: false },
      }));
    });
    const close = () => act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    preview.mockResolvedValueOnce(book).mockResolvedValueOnce({ ...book, id: "replacement" });
    const applying = deferred<{ project_id: string }>();
    submit.mockResolvedValueOnce({ project_id: "A", stats }).mockRejectedValueOnce(new ApiError("network", ""))
      .mockResolvedValueOnce({ project_id: "A", stats }).mockReturnValueOnce(applying.promise);
    await choose("first.txt");
    await click(fixed("book.rebuild"));
    await click(fixed("book.rebuildApply"));
    expect(container.querySelector('[role="dialog"] [role="alert"]')).not.toBeNull();
    close();
    await choose("second.txt");
    await click(fixed("book.rebuild"));
    await click(fixed("book.rebuildApply"));
    expect(submit.mock.calls[3][0]).toMatchObject({ id: "replacement", dry_run: false });
    if (outcome === "cancel") {
      cancel.mockResolvedValueOnce(undefined);
      await click(label("common.cancel"));
      status("jobs.state.cancelled");
      await act(async () => { applying.resolve({ project_id: "A" }); });
      close();
      expect(editor.reload).not.toHaveBeenCalled();
      publish();
    } else {
      publish();
      expect(editor.reload).not.toHaveBeenCalled();
      expect(editor.clearHistory).not.toHaveBeenCalled();
      if (outcome === "success") {
        await act(async () => { applying.resolve({ project_id: "A" }); });
      } else {
        await act(async () => { applying.reject(new ApiError("network", "")); });
        close();
      }
    }
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    publish();
    expect(editor.reload).toHaveBeenCalledOnce();
    expect(editor.clearHistory).toHaveBeenCalledOnce();
  });
});

it.each(["count", "cancel", "cancel then read"])("does not identify a pre-submit autosave as a book publication on %s", async stage => {
  await withEditor("en", async ({ preview, read, submit, cancel, choose, click, label, fixed, status }) => {
    const { WINDOW_ID } = await import("../src/lib/api");
    const { PROJECT_CHANGED } = await import("../src/lib/mcpBridge");
    preview.mockResolvedValueOnce(book);
    await choose("story.txt");
    submit.mockResolvedValueOnce({ project_id: "A", stats });
    if (stage !== "count") await click(fixed("book.rebuild"));
    const saving = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(saving.promise);
    const applying = deferred<{ project_id: string }>();
    submit.mockReturnValueOnce(applying.promise);
    await click(stage === "count" ? fixed("book.rebuild") : fixed("book.rebuildApply"));
    const publish = () => act(() => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
        detail: { changed: "project", pid: "A", rev: 2, by: `window:${WINDOW_ID}`, job: false },
      }));
    });
    publish();
    await act(async () => { saving.resolve(); });
    if (stage !== "count") {
      cancel.mockResolvedValueOnce(undefined);
      await click(label("common.cancel"));
      status("jobs.state.cancelled");
      await act(async () => { applying.resolve({ project_id: "A" }); });
      if (stage === "cancel then read") {
        read.mockResolvedValueOnce({ title: "One", text: "A page." });
        await click(fixed("book.editText"));
        expect(read).toHaveBeenCalledOnce();
      }
    } else publish();
    act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    publish();
    expect(editor.clearHistory).not.toHaveBeenCalled();
    expect(editor.reload).not.toHaveBeenCalled();
  });
});

it.each(["success", "failure"])("drains the outstanding voice assignment before flushing and counting: %s", async outcome => {
  editor.project.chapters = [{ id: "chapter", title: "One", blocks: [{ id: "a", text: "A page.", speaker: "Ada", takes: [] }] }];
  try {
    await withEditor("en", async ({ preview, submit, choose, click, fixed, container }) => {
      const { speechApi } = await import("../src/lib/speech");
      const casting = deferred<Awaited<ReturnType<typeof speechApi.autoCast>>>();
      vi.spyOn(speechApi, "autoCast").mockReturnValueOnce(casting.promise);
      const draft = { cast: {} };
      editor.edit.mockImplementation((change: (current: typeof draft) => typeof draft) => change(draft));
      await click(fixed("speech.autoCast"));
      expect(speechApi.autoCast).toHaveBeenCalledWith("A");
      preview.mockResolvedValueOnce(book);
      await choose("story.txt");
      const saving = deferred<void>();
      editor.flushStrict.mockReturnValueOnce(saving.promise);
      submit.mockResolvedValueOnce({ project_id: "A", stats });
      await click(fixed("book.rebuild"));
      expect(submit).not.toHaveBeenCalled();
      expect(editor.flushStrict).toHaveBeenCalledTimes(2);
      if (outcome === "success") {
        await act(async () => { casting.resolve({ picks: [{ speaker: "Ada", voice: "Reader" }] }); });
        expect(editor.edit).toHaveBeenCalledOnce();
        expect(draft.cast).toEqual({ Ada: "Reader" });
        expect(editor.edit.mock.invocationCallOrder[0]).toBeLessThan(editor.flushStrict.mock.invocationCallOrder[2]);
      } else {
        await act(async () => { casting.reject(new Error("voice assignment failed")); });
        expect(editor.edit).not.toHaveBeenCalled();
        expect(container.querySelector('main [role="alert"]')?.textContent).toContain("voice assignment failed");
      }
      expect(editor.flushStrict).toHaveBeenCalledTimes(3);
      expect(submit).not.toHaveBeenCalled();
      await act(async () => { saving.resolve(); });
      expect(submit).toHaveBeenCalledOnce();
      act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
      expect(container.querySelector('[role="dialog"]')).toBeNull();
      expect(draft.cast).toEqual(outcome === "success" ? { Ada: "Reader" } : {});
      expect(editor.reload).not.toHaveBeenCalled();
    });
  } finally {
    editor.project.chapters = [];
  }
});

it("cancels the apply UUID rather than the preview or count and keeps the dialog open", async () => {
  await withEditor("en", async ({ preview, submit, cancel, choose, click, fixed, label, status, container }) => {
    preview.mockResolvedValueOnce(book);
    await choose("story.txt");
    const applying = deferred<{ project_id: string }>();
    submit.mockResolvedValueOnce({ project_id: "A", stats }).mockReturnValueOnce(applying.promise);
    await click(fixed("book.rebuild"));
    await click(fixed("book.rebuildApply"));
    const apply = submit.mock.calls[1][1]!;
    expect(new Set([preview.mock.calls[0][1]!.id, submit.mock.calls[0][1]!.id, apply.id]).size).toBe(3);
    cancel.mockResolvedValueOnce(undefined);
    await click(label("common.cancel"));
    expect(cancel).toHaveBeenCalledWith(apply.id);
    expect(apply.controller.signal.aborted).toBe(true);
    status("jobs.state.cancelled");
    await act(async () => { applying.resolve({ project_id: "A" }); });
    expect(editor.reload).not.toHaveBeenCalled();
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(editor.clearHistory).not.toHaveBeenCalled();
    expect(editor.reload).not.toHaveBeenCalled();
  });
});

it("keeps the block limit gate and sends the selected size for both rebuild stages", async () => {
  const key = "speech.start.book.blockChars";
  const previous = localStorage.getItem(key);
  localStorage.setItem(key, JSON.stringify({ enabled: true, value: "425" }));
  try {
    await withEditor("en", async ({ preview, submit, choose, click, find, fixed, container }) => {
      preview.mockResolvedValueOnce(book);
      await choose("source.txt");
      const limit = [...container.querySelectorAll<HTMLInputElement>('[role="dialog"] input')]
        .find(input => input.getAttribute("aria-label") === fixed("speech.blockTargetChars"))!;
      const change = (value: string) => {
        Object.getOwnPropertyDescriptor(Object.getPrototypeOf(limit), "value")!.set!.call(limit, value);
        act(() => { limit.dispatchEvent(new Event("input", { bubbles: true })); });
      };
      const count = fixed("book.rebuild");
      change("0");
      expect(find(count)?.disabled).toBe(true);
      await click(count);
      expect(submit).not.toHaveBeenCalled();
      change("425");
      submit.mockResolvedValueOnce({ project_id: "A", stats }).mockResolvedValueOnce({ project_id: "" });
      await click(count);
      await click(fixed("book.rebuildApply"));
      expect(submit.mock.calls.map(([request]) => request.block_chars)).toEqual([425, 425]);
      expect(editor.reload).not.toHaveBeenCalled();
      expect(container.querySelector('[role="dialog"] [role="alert"]')?.textContent).toBe("project_id");
    });
  } finally {
    if (previous === null) localStorage.removeItem(key);
    else localStorage.setItem(key, previous);
  }
});
