/**
 * The whole life of a project's pronunciation dictionary in the window: the panel reading it apart from the project,
 * edits waiting for their save, a foreign save or a reload arriving meanwhile, imports that answer after a reload or
 * after Close, the interface language changing under a waiting edit, and the closing flush. The server answers are
 * seams this test drives by hand: no request leaves the test, and every answer is given when the test wants it.
 */
import { act, createElement, useEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DictEntry } from "../src/lib/speech";

interface Answer {
  resolve: (value: unknown) => void;
  reject: (error: unknown) => void;
  promise: Promise<unknown>;
}

function answer(): Answer {
  let resolve!: (value: unknown) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<unknown>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { resolve, reject, promise };
}

const seams = vi.hoisted(() => {
  const language: { value: string; listeners: Set<() => void> } = { value: "en", listeners: new Set() };
  const dict: DictEntry[] = [];
  let entrySeq = 0;
  const deferred = <T,>() => {
    let resolve!: (value: T) => void;
    let reject!: (error: unknown) => void;
    const promise = new Promise<T>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    return { resolve, reject, promise };
  };
  /** Project reads and saves the window makes, each answered by the test by hand. */
  const reads: { resolve: (value: unknown) => void; reject: (error: unknown) => void; promise: Promise<unknown> }[] = [];
  const writes: { resolve: (value: unknown) => void; reject: (error: unknown) => void; promise: Promise<unknown> }[] = [];
  const api = {
    dictionary: vi.fn(),
    dictionaryWithRev: vi.fn(),
    projectDictionary: vi.fn(),
    saveProjectDictionary: vi.fn(),
    saveDictionary: vi.fn(),
    dictionaryCounts: vi.fn(),
    importDictionary: vi.fn(),
    unknownWords: vi.fn(),
    getWithRev: vi.fn(() => {
      const next = deferred<unknown>();
      reads.push(next);
      return next.promise;
    }),
    putWithRev: vi.fn((...args: unknown[]) => {
      void args;
      const next = deferred<unknown>();
      writes.push(next);
      return next.promise;
    }),
  };
  const bridge = { changed: null as null | ((notice: Record<string, unknown>) => void) };
  const translators = new Map<string, (key: string, vars?: Record<string, unknown>) => string>();
  /** The translator of the current language: one identity per language, as the real one keeps it. */
  const translator = () => {
    let fn = translators.get(language.value);
    if (!fn) {
      const lang = language.value;
      fn = (key: string, vars?: Record<string, unknown>) => {
        let text = `${lang}:${key}`;
        const values = Object.values(vars ?? {});
        for (const [name, value] of Object.entries(vars ?? {})) text = text.replaceAll(`{{${name}}}`, String(value));
        // the mock key has no placeholders: keep the values so a test can see the cause a real translation shows
        return values.length ? `${text} ${values.join(" ")}` : text;
      };
      translators.set(lang, fn);
    }
    return fn;
  };
  return {
    language,
    translators,
    dict,
    api,
    bridge,
    reads,
    writes,
    translator,
    entry: (find = "", say = "") => ({
      id: `entry-${++entrySeq}`,
      enabled: true,
      kind: "word" as const,
      find,
      say,
      case_sensitive: false,
      whole_word: true,
      lang: "",
      voice: "",
      engine: "",
      note: "",
      source: "manual",
      review: "" as const,
    }),
    setLanguage(next: string) {
      language.value = next;
      for (const listener of language.listeners) listener();
    },
    t: (key: string) => translator()(key),
  };
});

vi.mock("react-i18next", async () => {
  const React = await import("react");
  return {
    useTranslation: () => {
      // a real translator rerenders its components when the language changes and keeps its identity otherwise
      React.useSyncExternalStore(
        (onChange: () => void) => {
          seams.language.listeners.add(onChange);
          return () => seams.language.listeners.delete(onChange);
        },
        () => seams.language.value,
      );
      return { t: seams.translator() };
    },
  };
});

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key, language: "en" }, DUB_LANGS: [] }));

vi.mock("../src/lib/speech", () => ({
  speechApi: seams.api,
  newEntry: (find = "", say = "") => seams.entry(find, say),
}));

vi.mock("../src/lib/listen", () => ({ listenApi: { getWithRev: vi.fn(), putWithRev: vi.fn() } }));

vi.mock("../src/lib/mcpBridge", () => ({
  PROJECT_CHANGED: "project",
  isMine: () => false,
  useChanged: (_event: string, onChange: (notice: Record<string, unknown>) => void) => {
    seams.bridge.changed = onChange;
  },
  useBridgeCommand: () => undefined,
}));

vi.mock("../src/lib/escape", () => ({ useEscapeLayer: () => undefined, LAYER_OPENED: "speech:layer-opened" }));
vi.mock("../src/lib/followJob", () => ({ followJob: () => Promise.resolve({}) }));
vi.mock("../src/lib/voices", () => ({ errorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/Hint", () => ({
  default: ({ children }: { children: unknown }) => children,
  Tip: ({ children }: { children: unknown }) => children,
}));

import DictionaryDialog from "../src/components/speech/DictionaryDialog";
import { ApiError, resetDictionaryRevisions } from "../src/lib/api";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const pid = "proj1";
const project = {
  kind: "speech" as const,
  version: 1,
  name: "P",
  created: 0,
  settings: {},
  cast: {},
  chapters: [{ title: "", blocks: [] }],
  dictionary: [],
} as unknown as Parameters<typeof DictionaryDialog>[0]["project"];

/** A dialog under test: its answers, the text the person sees, and the way to close it. */
class Panel {
  host = document.createElement("div");
  root: Root = createRoot(this.host);
  closed = 0;
  saved = 0;

  constructor() {
    document.body.append(this.host);
  }

  async mount(): Promise<void> {
    await act(async () => {
      this.root.render(
        createElement(DictionaryDialog, {
          pid,
          project,
          onSaved: () => {
            this.saved += 1;
          },
          onClose: () => {
            this.closed += 1;
          },
        }),
      );
    });
  }

  text(): string {
    return this.host.textContent ?? "";
  }

  inputs(): HTMLInputElement[] {
    return Array.from(this.host.querySelectorAll<HTMLInputElement>("input:not([type=file])"));
  }

  findInput(): HTMLInputElement {
    return this.inputs().find((input) => input.getAttribute("aria-label") === "en:dict.find")!;
  }

  sayInput(): HTMLInputElement {
    return this.inputs().find((input) => input.getAttribute("aria-label") === "en:dict.say")!;
  }

  buttons(): HTMLButtonElement[] {
    return Array.from(this.host.querySelectorAll<HTMLButtonElement>("button"));
  }

  button(label: string): HTMLButtonElement {
    return this.buttons().find((button) => (button.textContent ?? "").includes(label))!;
  }

  closeButton(): HTMLButtonElement {
    return this.buttons().find((button) => button.getAttribute("aria-label") === "en:a11y.close")!;
  }

  async click(button: HTMLButtonElement): Promise<void> {
    await act(async () => {
      button.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
  }

  /** Type into a controlled field as a person does: the native setter, then React's own input event. */
  async type(input: HTMLInputElement, value: string): Promise<void> {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    await act(async () => {
      setter?.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  async foreignChange(changed = "project"): Promise<void> {
    await act(async () => {
      seams.bridge.changed?.({ changed, pid, by: "other-window" });
    });
  }

  /** Let every timer that is due now run, in order, until `done` holds: no test waits on a real clock. */
  async settleUntil(done: () => boolean, step = 0): Promise<void> {
    for (let turn = 0; turn < 20 && !done(); turn += 1) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(step);
      });
    }
    expect(done(), "the window settles within a bounded number of timer turns").toBe(true);
  }

  /** Choose a dictionary file in the panel's hidden input, as the person does through the file dialog. */
  async importFile(name = "words.dic"): Promise<void> {
    const input = this.host.querySelector<HTMLInputElement>("input[type=file]")!;
    const file = new File([""], name);
    Object.defineProperty(input, "files", { value: [file], configurable: true });
    await act(async () => {
      input.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }

  async unmount(): Promise<void> {
    await act(async () => {
      this.root.unmount();
    });
    this.host.remove();
  }
}

function listAnswer(entries: DictEntry[], rev: number): unknown {
  return { entries, rev };
}

const counts = () => Promise.resolve({ counts: {} });

beforeEach(() => {
  resetDictionaryRevisions();
  vi.useFakeTimers();
  seams.dict.length = 0;
  seams.language.value = "en";
  seams.language.listeners.clear();
  seams.translators.clear();
  seams.api.dictionaryWithRev.mockReset();
  seams.api.dictionaryWithRev.mockResolvedValue({ entries: [], token: "token-0" });
  seams.api.projectDictionary.mockReset();
  seams.api.saveProjectDictionary.mockReset();
  seams.api.saveDictionary.mockReset();
  seams.api.dictionaryCounts.mockImplementation(counts);
  seams.api.importDictionary.mockReset();
  seams.api.unknownWords.mockImplementation(() => Promise.resolve({ words: [] }));
  seams.bridge.changed = null;
});

afterEach(() => {
  vi.useRealTimers();
  vi.clearAllMocks();
});

describe("a dictionary panel and the server it talks to", () => {
  it("mounts a bounded page of a large dictionary and searches the whole list", async () => {
    const entries = Array.from({ length: 117_703 }, (_, i) => seams.entry(`word${i}`, `spoken${i}`));
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer(entries, 1));
    const panel = new Panel();
    await panel.mount();
    const fields = () => panel.inputs().filter((input) => input.getAttribute("aria-label") === "en:dict.find");
    expect(fields()).toHaveLength(80);
    expect(fields()[0].value).toBe("word0");
    await panel.click(panel.host.querySelector<HTMLButtonElement>('button[aria-label="en:dict.nextPage"]')!);
    expect(fields()[0].value).toBe("word80");
    await panel.type(panel.host.querySelector<HTMLInputElement>('input[aria-label="en:dict.search"]')!, "word117702");
    expect(fields().map((input) => input.value)).toEqual(["word117702"]);
    expect(seams.api.saveProjectDictionary).not.toHaveBeenCalled();
    await panel.unmount();
  });

  it("waits for the stored rules before it lets an edit replace them", async () => {
    const panel = new Panel();
    const pending = answer();
    seams.api.projectDictionary.mockReturnValueOnce(pending.promise);
    await panel.mount();
    // the list has not arrived: nothing may be edited over it
    expect(panel.button("en:dict.add").disabled).toBe(true);
    await act(async () => {
      pending.resolve(listAnswer([seams.entry("замок", "з+амок")], 1));
      await pending.promise;
    });
    expect(panel.button("en:dict.add").disabled).toBe(false);
    await panel.click(panel.button("en:dict.add"));
    const added = panel.findInput();
    await panel.type(added, "кот");
    await panel.type(panel.sayInput(), "кот");
    const saving = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(saving.promise);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(600);
    });
    expect(seams.api.saveProjectDictionary).toHaveBeenCalledTimes(1);
    const [, saved] = seams.api.saveProjectDictionary.mock.calls[0] as [string, DictEntry[]];
    expect(saved.map((e) => e.find)).toEqual(["кот", "замок"]);
    await act(async () => {
      saving.resolve({ entries: saved });
      await saving.promise;
    });
    await panel.unmount();
  });

  it("keeps language changes from replacing an edit that waits for its save", async () => {
    const panel = new Panel();
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("say", "old")], 1));
    seams.api.dictionaryCounts.mockImplementation(counts);
    await panel.mount();
    // wait for the stored list to be shown, then edit it and let the 600 ms pass only after the language changes
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(panel.findInput().value).toBe("say");
    await panel.type(panel.findInput(), "say2");
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("say", "old")], 1));
    const saving = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(saving.promise);
    await act(async () => {
      seams.setLanguage("ru");
    });
    // a translator change alone does not read the stored list again over the edit that waits for its save
    expect(seams.api.projectDictionary).toHaveBeenCalledTimes(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(600);
    });
    expect(seams.api.saveProjectDictionary).toHaveBeenCalledTimes(1);
    const [, saved] = seams.api.saveProjectDictionary.mock.calls[0] as [string, DictEntry[]];
    expect(saved[0].find).toBe("say2");
    await act(async () => {
      saving.resolve({ entries: saved });
      await saving.promise;
    });
    await panel.unmount();
  });

  it("adds an import to the list a foreign reload accepts, never to the list it replaces", async () => {
    const panel = new Panel();
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("old", "старый")], 1));
    await panel.mount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    const imported = seams.entry("imported", "импорт");
    seams.api.importDictionary.mockResolvedValueOnce({ entries: [imported], source: "words.dic" });
    const reload = answer();
    seams.api.projectDictionary.mockReturnValueOnce(reload.promise);
    // the import answers and a foreign save reloads the list in the same moment, before React has run the reload's effects
    await act(async () => {
      void panel.importFile();
      seams.bridge.changed?.({ changed: "project", pid, by: "other-window" });
      await Promise.resolve();
    });
    await act(async () => {
      reload.resolve(listAnswer([seams.entry("foreign", "чужой")], 2));
      await reload.promise;
      await vi.advanceTimersByTimeAsync(50);
    });
    // the import's wait for the accepted list ends now; its append schedules the save of the two lists together
    await act(async () => {
      await vi.advanceTimersByTimeAsync(50);
    });
    const saving = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(saving.promise);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(600);
    });
    expect(seams.api.saveProjectDictionary, "the reloaded rules and the imported ones are saved together").toHaveBeenCalledTimes(1);
    const [, saved] = seams.api.saveProjectDictionary.mock.calls[0] as [string, DictEntry[]];
    expect(saved.map((entry) => entry.find)).toEqual(["foreign", "imported"]);
    await act(async () => {
      saving.resolve({ entries: saved });
      await saving.promise;
    });
    await panel.unmount();
  });

  it("saves the edit that still waits when the panel closes", async () => {
    const panel = new Panel();
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("old", "старый")], 1));
    await panel.mount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await panel.type(panel.findInput(), "edited");
    const saving = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(saving.promise);
    await panel.click(panel.closeButton());
    // the flush waits for the save it started, and the panel closes only once it is on the server
    expect(seams.api.saveProjectDictionary).toHaveBeenCalledTimes(1);
    const [, saved] = seams.api.saveProjectDictionary.mock.calls[0] as [string, DictEntry[]];
    expect(saved[0].find).toBe("edited");
    expect(panel.closed).toBe(0);
    await act(async () => {
      saving.resolve({ entries: saved });
      await saving.promise;
    });
    expect(panel.closed).toBe(1);
    await panel.unmount();
  });

  it("keeps a failing close open with the cause, and the retry saves and closes", async () => {
    const panel = new Panel();
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("old", "старый")], 1));
    await panel.mount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await panel.type(panel.findInput(), "edited");
    const failing = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(failing.promise);
    await act(async () => {
      void panel.click(panel.closeButton());
      await Promise.resolve();
    });
    await act(async () => {
      failing.reject(new Error("the disk is full"));
      await Promise.resolve();
    });
    expect(panel.closed, "a lost edit does not close the panel").toBe(0);
    expect(panel.text()).toContain("the disk is full");
    const saving = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(saving.promise);
    await act(async () => {
      void panel.click(panel.closeButton());
      await Promise.resolve();
    });
    const [, saved] = seams.api.saveProjectDictionary.mock.calls[1] as [string, DictEntry[]];
    expect(saved[0].find).toBe("edited");
    await act(async () => {
      saving.resolve({ entries: saved });
      await saving.promise;
    });
    expect(panel.closed).toBe(1);
    await panel.unmount();
  });

  it("waits for an import still on its way before it closes and saves what it brings", async () => {
    const panel = new Panel();
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("old", "старый")], 1));
    await panel.mount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    const imported = seams.entry("imported", "импорт");
    const importAnswer = answer();
    seams.api.importDictionary.mockReturnValueOnce(importAnswer.promise);
    await panel.importFile();
    await panel.click(panel.closeButton());
    const saving = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(saving.promise);
    await act(async () => {
      importAnswer.resolve({ entries: [imported], source: "words.dic" });
      await importAnswer.promise;
    });
    // the close waits for the import, then for the save it scheduled: both are driven here, no clock is waited on
    await panel.settleUntil(() => seams.api.saveProjectDictionary.mock.calls.length === 1, 50);
    expect(seams.api.saveProjectDictionary).toHaveBeenCalledTimes(1);
    const [, saved] = seams.api.saveProjectDictionary.mock.calls[0] as [string, DictEntry[]];
    expect(saved.map((entry) => entry.find)).toEqual(["old", "imported"]);
    expect(panel.closed).toBe(0);
    await act(async () => {
      saving.resolve({ entries: saved });
      await saving.promise;
    });
    await panel.settleUntil(() => panel.closed === 1, 0);
    await panel.unmount();
  });

  it("preserves a draft and offers explicit recovery after a foreign save", async () => {
    const panel = new Panel();
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("old", "pronounced")], 1));
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("remote", "server")], 2));
    await panel.mount();
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    await panel.type(panel.findInput(), "edited");
    const stale = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(stale.promise);
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    await panel.foreignChange();
    expect(panel.text()).toContain("en:dict.changedElsewhere");
    expect(seams.api.projectDictionary).toHaveBeenCalledTimes(2);
    await act(async () => {
      stale.resolve({ entries: [seams.entry("edited", "edited")] });
      await stale.promise;
    });
    expect(panel.findInput().value).toBe("edited");
    expect(panel.buttons().some((button) => (button.textContent ?? "").includes("en:dict.useServerVersion"))).toBe(true);
    expect(panel.buttons().some((button) => (button.textContent ?? "").includes("en:dict.overwriteWithDraft"))).toBe(true);
    await panel.click(panel.buttons().find((button) => (button.textContent ?? "").includes("en:dict.overwriteWithDraft"))!);
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    expect(seams.api.saveProjectDictionary, "overwriting is an explicit retry of the retained draft").toHaveBeenCalledTimes(2);
    expect((seams.api.saveProjectDictionary.mock.calls[1] as [string, DictEntry[]])[1][0].find).toBe("edited");
    await panel.unmount();
  });

  it("keeps a refused-save draft until the user accepts the server version", async () => {
    const panel = new Panel();
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("old", "pronounced")], 1));
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("remote", "server")], 2));
    await panel.mount();
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    await panel.type(panel.findInput(), "edited");
    const refused = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(refused.promise);
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    await act(async () => {
      refused.reject(new ApiError("project_changed", "someone else saved it"));
      await Promise.resolve();
    });
    expect(seams.api.projectDictionary).toHaveBeenCalledTimes(2);
    expect(panel.text()).toContain("someone else saved it");
    expect(panel.findInput().value).toBe("edited");
    expect(panel.buttons().some((button) => (button.textContent ?? "").includes("en:dict.useServerVersion"))).toBe(true);
    await panel.click(panel.buttons().find((button) => (button.textContent ?? "").includes("en:dict.useServerVersion"))!);
    expect(panel.findInput().value).toBe("remote");
    await panel.unmount();
  });
  it("retries a project dictionary draft only after accepting the remote revision", async () => {
    const panel = new Panel();
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("old", "original")], 1));
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("remote", "server")], 2));
    await panel.mount();
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    await panel.type(panel.findInput(), "edited");
    const refused = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(refused.promise);
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    await act(async () => {
      refused.reject(new ApiError("project_changed", "the project dictionary changed meanwhile"));
      await Promise.resolve();
    });
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(panel.findInput().value).toBe("edited");
    await panel.click(panel.buttons().find((button) => (button.textContent ?? "").includes("en:dict.overwriteWithDraft"))!);
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    expect(seams.api.saveProjectDictionary).toHaveBeenCalledTimes(2);
    expect((seams.api.saveProjectDictionary.mock.calls[1] as [string, DictEntry[]])[1][0].find).toBe("edited");
    await panel.unmount();
  });

  it("saves every rule of a large list, not a page of it", async () => {
    const panel = new Panel();
    const large = Array.from({ length: 500 }, (_, index) => seams.entry(`word${index}`, `say${index}`));
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer(large, 1));
    await panel.mount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await panel.type(panel.findInput(), "word-first");
    const saving = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(saving.promise);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(600);
    });
    const [, saved] = seams.api.saveProjectDictionary.mock.calls[0] as [string, DictEntry[]];
    expect(saved).toHaveLength(500);
    expect(saved[0].find).toBe("word-first");
    await act(async () => {
      saving.resolve({ entries: saved });
      await saving.promise;
    });
    await panel.unmount();
  });

  it("saves an emptied dictionary as the empty list", async () => {
    const panel = new Panel();
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("only", "единственный")], 1));
    await panel.mount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    const remove = panel.buttons().find((button) => button.getAttribute("aria-label") === "en:dict.remove")!;
    await panel.click(remove);
    const saving = answer();
    seams.api.saveProjectDictionary.mockReturnValueOnce(saving.promise);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(600);
    });
    const [, saved] = seams.api.saveProjectDictionary.mock.calls[0] as [string, DictEntry[]];
    expect(saved).toEqual([]);
    await act(async () => {
      saving.resolve({ entries: saved });
      await saving.promise;
    });
    await panel.unmount();
  });

  it("imports into the global tab's own list", async () => {
    const panel = new Panel();
    const global = seams.entry("global", "глобальный");
    seams.api.dictionaryWithRev.mockResolvedValueOnce({ entries: [global], token: "token-1" });
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("project", "проект")], 1));
    await panel.mount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    const globalTab = panel.buttons().find((button) => (button.textContent ?? "").includes("en:dict.global"))!;
    await panel.click(globalTab);
    const imported = seams.entry("imported", "импорт");
    seams.api.importDictionary.mockResolvedValueOnce({ entries: [imported], source: "words.dic" });
    await panel.importFile();
    const saving = answer();
    seams.api.saveDictionary.mockReturnValueOnce(saving.promise);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(600);
    });
    expect(seams.api.saveProjectDictionary, "an import in the global tab does not touch the project's list").not.toHaveBeenCalled();
    expect(seams.api.saveDictionary).toHaveBeenCalledTimes(1);
    const [saved, token] = seams.api.saveDictionary.mock.calls[0] as [DictEntry[], string];
    expect(saved.map((entry) => entry.find)).toEqual(["global", "imported"]);
    expect(token, "the save names the content token the list was read at").toBe("token-1");
    await act(async () => {
      saving.resolve({ entries: saved, token: "token-2" });
      await saving.promise;
    });
    await panel.unmount();
  });

  it("saves the global list with the token it was read at and takes the new one", async () => {
    const panel = new Panel();
    const global = seams.entry("global", "глобальный");
    seams.api.dictionaryWithRev.mockResolvedValueOnce({ entries: [global], token: "token-a" });
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([], 1));
    await panel.mount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await panel.click(panel.buttons().find((button) => (button.textContent ?? "").includes("en:dict.global"))!);
    await panel.type(panel.findInput(), "edited");
    const first = answer();
    seams.api.saveDictionary.mockReturnValueOnce(first.promise);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(600);
    });
    expect((seams.api.saveDictionary.mock.calls[0] as [DictEntry[], string])[1]).toBe("token-a");
    await act(async () => {
      first.resolve({ entries: [global], token: "token-b" });
      await first.promise;
    });
    // the next edit is based on the token the save named, not on the one the list was first read at
    await panel.type(panel.findInput(), "edited-again");
    const second = answer();
    seams.api.saveDictionary.mockReturnValueOnce(second.promise);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(600);
    });
    expect(seams.api.saveDictionary).toHaveBeenCalledTimes(2);
    expect((seams.api.saveDictionary.mock.calls[1] as [DictEntry[], string])[1]).toBe("token-b");
    await act(async () => {
      second.resolve({ entries: [global], token: "token-c" });
      await second.promise;
    });
    await panel.unmount();
  });

  it("uses the preceding response token for a global save queued while another save is running", async () => {
    const panel = new Panel();
    seams.api.dictionaryWithRev.mockResolvedValueOnce({ entries: [seams.entry("global", "globally")], token: "token-a" });
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([], 1));
    await panel.mount();
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    await panel.click(panel.buttons().find((button) => (button.textContent ?? "").includes("en:dict.global"))!);
    await panel.type(panel.findInput(), "first edit");
    const first = answer();
    seams.api.saveDictionary.mockReturnValueOnce(first.promise);
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    expect(seams.api.saveDictionary).toHaveBeenCalledTimes(1);
    await panel.type(panel.findInput(), "second edit while first PUT is pending");
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    expect(seams.api.saveDictionary).toHaveBeenCalledTimes(1);
    await act(async () => {
      first.resolve({ entries: [], token: "token-b" });
      await first.promise;
    });
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(seams.api.saveDictionary).toHaveBeenCalledTimes(2);
    expect((seams.api.saveDictionary.mock.calls[1] as [DictEntry[], string])[1]).toBe("token-b");
    await panel.unmount();
  });

  it("keeps and explicitly retries a dirty global draft after accepting the new token", async () => {
    const panel = new Panel();
    seams.api.dictionaryWithRev.mockResolvedValueOnce({ entries: [seams.entry("global", "globally")], token: "token-1" });
    seams.api.dictionaryWithRev.mockResolvedValueOnce({ entries: [seams.entry("remote", "server")], token: "token-2" });
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([], 1));
    await panel.mount();
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    await panel.click(panel.buttons().find((button) => (button.textContent ?? "").includes("en:dict.global"))!);
    await panel.type(panel.findInput(), "edited");
    const refused = answer();
    seams.api.saveDictionary.mockReturnValueOnce(refused.promise);
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    await act(async () => {
      refused.reject(new ApiError("project_changed", "someone else saved the global dictionary"));
      await Promise.resolve();
    });
    expect(seams.api.dictionaryWithRev).toHaveBeenCalledTimes(2);
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(panel.text()).toContain("someone else saved the global dictionary");
    expect(panel.findInput().value).toBe("edited");
    await panel.click(panel.buttons().find((button) => (button.textContent ?? "").includes("en:dict.overwriteWithDraft"))!);
    const retry = answer();
    seams.api.saveDictionary.mockReturnValueOnce(retry.promise);
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    expect(seams.api.saveDictionary).toHaveBeenCalledTimes(2);
    expect((seams.api.saveDictionary.mock.calls[1] as [DictEntry[], string])[1]).toBe("token-2");
    await act(async () => { retry.resolve({ entries: [], token: "token-3" }); await retry.promise; });
    await panel.unmount();
  });
  it("names the cause when the rule counts cannot be read", async () => {
    const panel = new Panel();
    seams.api.dictionaryCounts.mockRejectedValue(new Error("the counts request failed"));
    seams.api.projectDictionary.mockResolvedValueOnce(listAnswer([seams.entry("global", "глобальный")], 1));
    await panel.mount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(400);
    });
    expect(panel.text()).toContain("en:dict.countsFailed");
    expect(panel.text()).toContain("the counts request failed");
    await panel.unmount();
  });
});

/**
 * The project editor behind the panel: its own reads and saves are seams too, so a save that answers out of order, a
 * deferred dictionary refresh and a failed autosave are driven exactly, without waiting for a timer or a socket.
 */
import { useSpeechProject } from "../src/lib/useSpeechProject";

type Hook = ReturnType<typeof useSpeechProject>;

/** Carries the hook of the last render out of the harness once the render is done, as an effect and not a render side effect. */
function HookHarness({ pid: projectId, onHook }: { pid: string; onHook: (hook: Hook) => void }) {
  const hook = useSpeechProject(projectId);
  useEffect(() => { onHook(hook); });
  return createElement("div", null, hook.project?.name ?? "loading");
}

const projectNamed = (name: string) =>
  ({
    kind: "speech",
    version: 1,
    name,
    created: 0,
    settings: { params: {}, qc: {}, normalize_off: [] },
    cast: {},
    chapters: [],
    dictionary: [],
    key: "",
    tracks: [],
  }) as unknown as NonNullable<Hook["project"]>;

class Editor {
  host = document.createElement("div");
  root: Root = createRoot(this.host);
  latest: Hook | null = null;

  constructor() {
    document.body.append(this.host);
  }

  hook(): Hook {
    if (!this.latest) throw new Error("the hook is not mounted");
    return this.latest;
  }

  async mount(): Promise<void> {
    await act(async () => {
      this.root.render(createElement(HookHarness, { pid, onHook: (hook: Hook) => { this.latest = hook; } }));
    });
  }

  async read(index: number, project: unknown, rev: number): Promise<void> {
    await act(async () => {
      seams.reads[index].resolve({ project, rev });
      await Promise.resolve();
    });
  }

  async writeSucceeds(index: number, project: unknown, rev: number): Promise<void> {
    await act(async () => {
      seams.writes[index].resolve({ project, rev });
      await Promise.resolve();
    });
  }

  async writeFails(index: number, error: unknown): Promise<void> {
    await act(async () => {
      seams.writes[index].reject(error);
      await Promise.resolve();
    });
  }

  async unmount(): Promise<void> {
    await act(async () => {
      this.root.unmount();
    });
    this.host.remove();
  }
}

describe("the project editor a dictionary save shares with the text", () => {
  beforeEach(() => {
    seams.reads.length = 0;
    seams.writes.length = 0;
  });

  it("does not let an older save's success clear a newer edit's failure", async () => {
    const editor = new Editor();
    await editor.mount();
    await editor.read(0, projectNamed("P0"), 0);

    // edit A is being saved and the server answers slowly
    await act(async () => {
      editor.hook().edit((project) => ({ ...project, name: "A" }));
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(seams.writes).toHaveLength(1);
    // B queues behind A so A cannot clear a later save failure.
    await act(async () => {
      editor.hook().edit((project) => ({ ...project, name: "B" }));
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(seams.writes).toHaveLength(1);
    // a dictionary save asked the editor to refresh its block statuses while both saves were on their way
    await act(async () => {
      editor.hook().refresh();
    });
    await editor.writeSucceeds(0, projectNamed("A"), 1);
    expect(seams.writes).toHaveLength(2);
    await editor.writeFails(1, new Error("disk full"));
    expect(seams.reads, "the failed edit is not replaced by a read of the persisted A").toHaveLength(1);
    expect(editor.hook().project?.name).toBe("B");
    expect(editor.hook().error).toContain("disk full");
    // the closing flush retries B and only then the deferred refresh may read the saved state
    let closing: Promise<void>;
    await act(async () => {
      closing = editor.hook().flush();
      await Promise.resolve();
    });
    expect(seams.writes).toHaveLength(3);
    await editor.writeSucceeds(2, projectNamed("B"), 2);
    await act(async () => {
      await Promise.resolve();
    });
    await act(async () => {
      await closing!;
    });
    expect(seams.reads).toHaveLength(2);
    await editor.read(1, projectNamed("B"), 2);
    await act(async () => {
      await closing!;
    });
    expect(editor.hook().project?.name).toBe("B");
    expect(editor.hook().error).toBeNull();
    await editor.unmount();
  });

  it("ignores an old write failure after a replacement installed a newer project", async () => {
    const editor = new Editor();
    await editor.mount();
    await editor.read(0, projectNamed("P0"), 0);
    await act(async () => {
      editor.hook().edit((project) => ({ ...project, name: "local" }));
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(seams.writes).toHaveLength(1);
    await act(async () => { editor.hook().install(projectNamed("replacement"), 1); });
    await editor.writeFails(0, new Error("late disk error"));
    expect(editor.hook().error).toBeNull();
    expect(editor.hook().project?.name).toBe("replacement");
    await editor.unmount();
  });

  it("keeps a retried read from replacing an edit that starts waiting meanwhile", async () => {
    const editor = new Editor();
    await editor.mount();
    await editor.read(0, projectNamed("P0"), 0);
    // a local save is on its way and a foreign change reads the project meanwhile
    await act(async () => {
      editor.hook().edit((project) => ({ ...project, name: "A" }));
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(seams.writes).toHaveLength(1);
    await act(async () => {
      seams.bridge.changed?.({ pid, by: "other-window" });
      await Promise.resolve();
    });
    expect(seams.reads).toHaveLength(1);
    await editor.writeSucceeds(0, projectNamed("A"), 1);
    expect(seams.reads).toHaveLength(2);
    // The deferred read started after A. B is edited while that read is in flight.
    await act(async () => {
      editor.hook().edit((project) => ({ ...project, name: "B" }));
      seams.reads[1].resolve({ project: projectNamed("A"), rev: 1 });
      await Promise.resolve();
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(seams.reads, "an edit that waits is not read over").toHaveLength(2);
    expect(editor.hook().project?.name).toBe("B");
    // the edit is saved, and only then the deferred read runs
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(seams.writes).toHaveLength(2);
    await editor.writeSucceeds(1, projectNamed("B"), 2);
    await act(async () => {
      await Promise.resolve();
    });
    expect(seams.reads).toHaveLength(3);
    await editor.read(2, projectNamed("B"), 2);
    expect(editor.hook().project?.name).toBe("B");
    await editor.unmount();
  });
});

export { Panel, answer, seams, listAnswer, counts, pid, project };
