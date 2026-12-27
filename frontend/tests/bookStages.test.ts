// @vitest-environment happy-dom
import { act, createElement, type ComponentType, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api, resetProjectRevisions } from "../src/lib/api";
import { CONTINUOUS_KEY } from "../src/lib/continuousPlayback";
import { summarizeBookStages } from "../src/lib/blockFilter";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { speechApi, type Block, type BlockState, type EngineCaps, type SpeechProject, type Take } from "../src/lib/speech";
import { block, project, settings, take } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";

const hoisted = vi.hoisted(() => ({
  engines: [
    { id: "higgs", name: "Higgs", languages: ["ru", "en"], params: [], seed_modes: [], tag_format: "", tags: [], sentence_tags: [], glued_tags: [], direction: true, direction_presets_only: false, clone: "", continuation: false, streaming: false, deterministic_seed: false, max_chars: 0, reads: { stress: true, yo: true, phonemes: false, accent: false }, presets: [], needs_voice: true, ref_text_required: false, ref_max_secs: null, unavailable: null },
    { id: "silent", name: "Silent", languages: ["ru", "en"], params: [], seed_modes: [], tag_format: "", tags: [], sentence_tags: [], glued_tags: [], direction: false, direction_presets_only: false, clone: "", continuation: false, streaming: false, deterministic_seed: false, max_chars: 0, reads: { stress: false, yo: false, phonemes: false, accent: false }, presets: [], needs_voice: false, ref_text_required: false, ref_max_secs: null, unavailable: null },
  ],
  editor: null as unknown,
  reportTarget: "",
  audio: [] as unknown[],
}));

vi.mock("../src/lib/i18n", () => {
  const t = (key: string, params?: Record<string, unknown>) =>
    params && Object.hasOwn(params, "n") ? `${key}:${String(params.n)}` : key;
  return { default: { language: "en", t, changeLanguage: vi.fn() }, DUB_LANGS: [] };
});
vi.mock("react-i18next", () => {
  const t = (key: string, params?: Record<string, unknown>) =>
    params && Object.hasOwn(params, "n") ? `${key}:${String(params.n)}` : key;
  return { useTranslation: () => ({ t, i18n: { language: "en" } }) };
});
vi.mock("../src/lib/speech", async (importOriginal) => {
  const speech = await importOriginal<typeof import("../src/lib/speech")>();
  return { ...speech, speechApi: { ...speech.speechApi, get: vi.fn(), put: vi.fn() } };
});
vi.mock("../src/lib/blockFilter", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../src/lib/blockFilter")>();
  return {
    ...actual,
    summarizeBookStages: vi.fn((...args: Parameters<typeof actual.summarizeBookStages>) => actual.summarizeBookStages(...args)),
  };
});
vi.mock("../src/lib/useSpeechProject", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../src/lib/useSpeechProject")>();
  return {
    ...actual,
    useSpeechProject(pid: string) {
      const value = actual.useSpeechProject(pid);
      hoisted.editor = value;
      return value;
    },
  };
});
vi.mock("../src/lib/editorBridge", () => ({ usePublishEditor: vi.fn() }));
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: () => null }));
vi.mock("../src/lib/engines", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../src/lib/engines")>();
  return { ...actual, useEngines: () => hoisted.engines as EngineCaps[] };
});
vi.mock("../src/lib/voices", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../src/lib/voices")>();
  return { ...actual, useVoices: () => ({ listing: null, error: null, reload: vi.fn(), patch: vi.fn() }) };
});
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/EngineSelect", () => ({ default: () => null }));
vi.mock("../src/components/speech/OwnParams", () => ({ default: () => null }));
vi.mock("../src/components/speech/Transport", () => ({ default: () => null }));
vi.mock("../src/components/speech/BlockDictation", () => ({
  default: ({ children }: { children?: ReactNode }) => children ?? null,
}));
vi.mock("../src/components/speech/QualityReport", async () => {
  const { createElement } = await import("react");
  return {
    QualityButton: ({ onOpen }: { onOpen: () => void }) =>
      createElement("button", { type: "button", "data-quality-open": "", onClick: onOpen }, "quality"),
    default: ({ onJump, onClose }: { onJump: (id: string) => void; onClose: () => void }) =>
      createElement("button", {
        type: "button", "data-report-jump": "",
        onClick: () => { onJump(hoisted.reportTarget); onClose(); },
      }, "jump"),
  };
});
vi.mock("../src/components/speech/BlockRow", async () => {
  const { createElement } = await import("react");
  type Actions = { select: (range: boolean, toggle: boolean) => void; play: () => void; setText: (text: string) => void };
  type Props = { block: Block; state: BlockState; selected?: boolean; a: Actions };
  return {
    default: ({ block, state, selected, a }: Props) =>
      createElement("li", { id: `block-${block.id}`, "data-block-row": block.id },
        createElement("input", {
          type: "checkbox", "aria-label": "speech.selectBlock", checked: !!selected,
          onChange: () => a.select(false, true),
        }),
        createElement("span", { "data-block-state": state }, block.text),
        createElement("button", {
          type: "button", "data-block-play": "", disabled: !block.takes.length,
          onClick: () => a.play(),
        }, "play"),
        createElement("textarea", {
          "aria-label": "block-text", value: block.text,
          onChange: (event: { target: HTMLTextAreaElement }) => a.setText(event.target.value),
        }),
      ),
    ChapterVoicePicker: () => null,
  };
});
vi.mock("../src/components/speech/LazyBlock", async () => {
  const { createElement } = await import("react");
  return {
    default: ({ id, keep, children }: { id: string; keep: boolean; children: () => ReactNode }) =>
      keep ? children() : createElement("li", { id: `block-${id}`, "data-cold-block": id }),
  };
});

class FakeAudio extends EventTarget {
  currentTime = 0;
  duration = 2;
  paused = true;
  volume = 1;
  playbackRate = 1;
  onended: (() => void) | null = null;
  error: MediaError | null = null;
  networkState = 0;
  readyState = 0;
  readonly src: string;
  constructor(src: string) {
    super();
    this.src = src;
    hoisted.audio.push(this);
  }
  play() {
    this.paused = false;
    return Promise.resolve();
  }
  pause() {
    this.paused = true;
  }
}

const engines = hoisted.engines as EngineCaps[];
const readyStatus = (b: Block) => ({ state: "ready" as const, key: b.takes.find((item) => item.n === b.active)!.key });
const readyBlock = (id: string, n: number, overrides: Partial<Block> = {}) =>
  block(id, `text ${id}`, [take(n)], { speaker: "Narrator", voice: "Voice", active: n, ...overrides });
const pendingBlock = (id: string, text: string, voice: string | null): Block =>
  block(id, text, [], { speaker: "Narrator", voice });

function withReady(count: number, pending: Block[] = []): SpeechProject {
  const blocks: Block[] = [];
  const status: NonNullable<SpeechProject["status"]> = {};
  for (let i = 1; i <= count; i++) {
    const item = readyBlock(`r${i}`, i);
    blocks.push(item);
    status[item.id] = readyStatus(item);
  }
  for (const item of pending) {
    blocks.push(item);
    status[item.id] = { state: "pending", key: "" };
  }
  return project(blocks, { status, cast: {}, settings: settings({ voice: null }) });
}

function fiveThousand(): SpeechProject {
  return withReady(4998, [pendingBlock("p1", "prepared text", "Voice"), pendingBlock("p2", "raw text", null)]);
}

function factItems(summary: ReturnType<typeof summarizeBookStages>, fact: keyof ReturnType<typeof summarizeBookStages>["ids"]) {
  return [...summary.ids[fact]];
}

let container: HTMLDivElement;
let root: Root | null = null;

beforeEach(() => {
  vi.useFakeTimers();
  resetProjectRevisions();
  vi.mocked(speechApi.get).mockReset();
  vi.mocked(speechApi.put).mockReset();
  hoisted.audio.length = 0;
  hoisted.reportTarget = "";
  localStorage.removeItem("speech-simple-mode");
  localStorage.removeItem(CONTINUOUS_KEY);
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  vi.stubGlobal("Audio", FakeAudio);
  const matchMedia = window.matchMedia.bind(window);
  vi.spyOn(window, "matchMedia").mockImplementation((query) => {
    const media = matchMedia(query);
    if (query === "(min-width: 1280px)") Object.defineProperty(media, "matches", { value: true });
    return media;
  });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url.endsWith("/settings/ui-lang")) return Response.json({});
    throw new Error(`Unexpected request: ${url}`);
  }));
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.mocked(summarizeBookStages).mockClear();
});

afterEach(async () => {
  if (root) {
    await act(async () => root?.unmount());
    root = null;
  }
  container?.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

async function mountEditor(initial: SpeechProject) {
  const studio = createFakeStudio({ book: initial });
  vi.mocked(speechApi.get).mockImplementation(studio.speechApi.get);
  vi.mocked(speechApi.put).mockImplementation(studio.speechApi.put);
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "hidden" });
  vi.spyOn(speechApi, "takeUrl").mockImplementation((_pid, file) => file);
  const { default: ProjectEditor } = await vi.importActual<{
    default: ComponentType<{ pid: string; onBack: () => void }>;
  }>("../src/components/speech/ProjectEditor");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  await act(async () => {
    root!.render(createElement(ProjectEditor, { pid: "book", onBack: vi.fn() }));
  });
}

const click = (element: Element | null) => act(async () => {
  if (!element) throw new Error("Element not found");
  (element as HTMLButtonElement).click();
});

const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

const statusSelect = () => Array.from(container.querySelectorAll<HTMLSelectElement>("select"))
  .find((select) => Array.from(select.options).some((option) => option.value === "pending"))!;

function typeText(input: HTMLTextAreaElement, text: string) {
  return act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function rowIds(): string[] {
  return Array.from(container.querySelectorAll<HTMLElement>('[data-block-scroll] li[id^="block-"]')).map((item) => item.id);
}

describe("book stages", () => {
  it("derives a 5000-block book with two pending blocks in one pass", () => {
    const book = fiveThousand();
    let reads = 0;
    const blocks = book.chapters[0].blocks;
    book.chapters[0].blocks = new Proxy(blocks, {
      get(target, property, receiver) {
        if (typeof property === "string" && /^\d+$/.test(property)) reads++;
        return Reflect.get(target, property, receiver);
      },
    });
    const summary = summarizeBookStages(book, engines);
    expect(reads).toBe(5000);
    expect(summary.active).toBe(5000);
    expect(summary.ids.unvoiced).toEqual(["p1", "p2"]);
    expect(summary.ids.voiced).toHaveLength(4998);
    expect(summary.ids.prepared).toEqual(["p1"]);
    expect(summary.ids.raw).toEqual(["p2"]);
  });

  it("keeps preparation, voice, review, stale, failure, hidden and missing facts apart", () => {
    const failedQc = take(7, {
      qc: { text_checked: true, wer: 0, words: 1, inserted: 0, deleted: 0, substituted: 0, heard: "x", passed: false, similarity: null, similar: null, issues: ["tail"] },
    });
    const prepared = pendingBlock("prepared", "one", "Voice");
    const rawVoice = pendingBlock("raw-voice", "one", null);
    const rawEmpty = block("raw-empty", "  ", [], { speaker: "Narrator", voice: "Voice" });
    const unchecked = pendingBlock("unchecked", "one", "Voice");
    const noVoiceEngine = block("no-voice-engine", "one", [], { speaker: "Narrator", voice: null, engine: "silent" });
    const awaiting = readyBlock("awaiting", 2);
    const approved = readyBlock("approved", 3, { review: "approved", approved_take: 3, approved_take_inferred: false });
    const approvedOther = readyBlock("approved-other", 4, { review: "approved", approved_take: 2, approved_take_inferred: false });
    const approvedInferred = readyBlock("approved-inferred", 5, { review: "approved", approved_take: 5, approved_take_inferred: true });
    const fix = readyBlock("fix", 6, { review: "fix" });
    const failedCurrent = readyBlock("failed-current", 7, { takes: [failedQc] });
    const failedMissing = readyBlock("failed-missing", 8);
    const stale = readyBlock("stale", 9);
    const missing = readyBlock("missing", 10, { takes: [], active: null });
    const hidden = readyBlock("hidden", 11, { hidden: true });
    const skipped = readyBlock("skipped", 12);
    const all = [prepared, rawVoice, rawEmpty, unchecked, noVoiceEngine, awaiting, approved, approvedOther,
      approvedInferred, fix, failedCurrent, failedMissing, stale, missing, hidden, skipped];
    const status: NonNullable<SpeechProject["status"]> = {
      prepared: { state: "pending", key: "" },
      "raw-voice": { state: "pending", key: "" },
      "raw-empty": { state: "pending", key: "" },
      "no-voice-engine": { state: "pending", key: "" },
      awaiting: { state: "ready", key: "k2" },
      approved: { state: "ready", key: "k3" },
      "approved-other": { state: "ready", key: "k4" },
      "approved-inferred": { state: "ready", key: "k5" },
      fix: { state: "ready", key: "k6" },
      "failed-current": { state: "failed", key: "k7" },
      "failed-missing": { state: "failed", key: "other" },
      stale: { state: "stale", key: "k9" },
      missing: { state: "ready", key: "k10" },
      hidden: { state: "ready", key: "k11" },
      skipped: { state: "skipped", key: "k12" },
    };
    const summary = summarizeBookStages(project(all, { status, cast: {}, settings: settings({ voice: null }) }), engines);
    expect(factItems(summary, "raw")).toEqual(["raw-voice", "raw-empty"]);
    expect(factItems(summary, "prepared")).toEqual(["prepared", "no-voice-engine"]);
    expect(factItems(summary, "unchecked")).toEqual(["unchecked"]);
    expect(factItems(summary, "unvoiced")).toEqual(["prepared", "raw-voice", "raw-empty", "unchecked", "no-voice-engine"]);
    expect(factItems(summary, "voiced")).toEqual(["awaiting", "approved", "approved-other", "approved-inferred", "fix", "failed-current"]);
    expect(factItems(summary, "awaiting")).toEqual(["awaiting", "approved-other", "approved-inferred", "failed-current"]);
    expect(factItems(summary, "confirmed")).toEqual(["approved"]);
    expect(factItems(summary, "fix")).toEqual(["fix"]);
    expect(factItems(summary, "failed")).toEqual(["failed-current", "failed-missing"]);
    expect(factItems(summary, "stale")).toEqual(["stale"]);
    expect(factItems(summary, "missing")).toEqual(["missing"]);
    expect(factItems(summary, "hidden")).toEqual(["hidden"]);
    expect(factItems(summary, "skipped")).toEqual(["skipped"]);
    expect(summary.active).toBe(14);
  });
});

describe("book stages in the editor", () => {
  it("filters 5000 blocks down to both unvoiced blocks and reaches each by id", async () => {
    await mountEditor(fiveThousand());
    vi.mocked(summarizeBookStages).mockClear();
    await click(container.querySelector('[data-book-stage="voicing"]'));
    expect(statusSelect().value).toBe("pending");
    expect(Array.from(statusSelect().options).find((option) => option.value === "pending")?.textContent).toContain("2");
    expect(rowIds()).toEqual(["block-p1", "block-p2"]);

    const search = container.querySelector<HTMLInputElement>("input[placeholder]")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(search, "prepared");
      search.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(rowIds()).toEqual(["block-p1"]);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(search, "");
      search.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(rowIds()).toEqual(["block-p1", "block-p2"]);

    await click(container.querySelector("[data-stage-next]"));
    expect(container.querySelector<HTMLInputElement>('[data-block-row="p1"] input[type="checkbox"]')?.checked).toBe(true);
    await click(container.querySelector("[data-stage-next]"));
    expect(container.querySelector<HTMLInputElement>('[data-block-row="p2"] input[type="checkbox"]')?.checked).toBe(true);
    expect(vi.mocked(summarizeBookStages)).not.toHaveBeenCalled();
    expect(speechApi.synth).not.toHaveBeenCalled();
  }, 20000);

  it("recounts once on input and survives the current block disappearing after an event", async () => {
    const empty = block("a", "", [], { speaker: "Narrator", voice: "Voice" });
    const ready = pendingBlock("b", "ready text", "Voice");
    const book = project([empty, ready], {
      status: { a: { state: "pending", key: "" }, b: { state: "pending", key: "" } },
      cast: {}, settings: settings({ voice: null }),
    });
    await mountEditor(book);
    await click(container.querySelector('[data-book-stage="preparation"]'));
    expect(container.querySelector('[data-stage-fact="raw"]')?.textContent).toContain("1");
    expect(container.querySelector('[data-stage-fact="prepared"]')?.textContent).toContain("1");
    const field = container.querySelector<HTMLTextAreaElement>("#block-a textarea")!;
    vi.mocked(summarizeBookStages).mockClear();
    await typeText(field, "new text");
    expect(container.querySelector('[data-stage-fact="raw"]')?.textContent).toContain("0");
    expect(container.querySelector('[data-stage-fact="prepared"]')?.textContent).toContain("2");
    expect(vi.mocked(summarizeBookStages)).toHaveBeenCalledTimes(1);
    await act(async () => {
      await (hoisted.editor as { flushStrict: () => Promise<void> }).flushStrict();
    });
    vi.mocked(summarizeBookStages).mockClear();
    expect(Array.from(container.querySelectorAll("[data-stage-fact]")).map((item) => item.textContent))
      .toEqual(["issue047.preparationRaw:0", "issue047.preparationPrepared:2", "issue047.preparationUnchecked:0"]);

    await click(container.querySelector('[data-stage-fact="prepared"]'));
    expect(container.querySelector('[data-stage-fact="prepared"]')?.getAttribute("aria-pressed")).toBe("true");
    expect(["a", "b"].map((id) => [id, container.querySelector<HTMLInputElement>(`[data-block-row="${id}"] input[type="checkbox"]`)?.checked]))
      .toEqual([["a", true], ["b", false]]);
    const next = project([ready], {
      status: { b: { state: "pending", key: "" } },
      cast: {}, settings: settings({ voice: null }),
    });
    vi.mocked(speechApi.get).mockResolvedValueOnce(next);
    await act(async () => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "book" } }));
    });
    expect(container.querySelector("#block-a")).toBeNull();
    expect(container.querySelector('[data-stage-fact="prepared"]')?.textContent).toContain("1");
    await click(container.querySelector("[data-stage-next]"));
    expect(container.querySelector<HTMLInputElement>('[data-block-row="b"] input[type="checkbox"]')?.checked).toBe(true);
  });

  it("reveals a hidden report target, waits for the row and restores the prior selection", async () => {
    const book = withReady(248, [pendingBlock("p", "pending text", "Voice")]);
    await mountEditor(book);
    await click(container.querySelector('[data-book-stage="voicing"]'));
    await click(container.querySelector('[data-stage-fact="unvoiced"]'));
    expect(container.querySelector('[data-block-row="p"]')).not.toBeNull();
    vi.mocked(summarizeBookStages).mockClear();

    hoisted.reportTarget = "r1";
    await click(container.querySelector("[data-quality-open]"));
    await click(container.querySelector("[data-report-jump]"));
    expect(statusSelect().value).toBe("all");
    expect(container.querySelector('[data-block-row="r1"]')).not.toBeNull();
    expect(container.querySelector('[data-block-row="r1"] textarea')).not.toBe(document.activeElement);
    expect(container.querySelector("[data-return-selection]")).not.toBeNull();
    expect(vi.mocked(summarizeBookStages)).not.toHaveBeenCalled();

    await click(container.querySelector("[data-return-selection]"));
    expect(container.querySelector<HTMLInputElement>('[data-block-row="p"] input[type="checkbox"]')?.checked).toBe(true);
    expect(container.querySelector("[data-return-selection]")).toBeNull();
    expect(vi.mocked(summarizeBookStages)).not.toHaveBeenCalled();
    expect(speechApi.synth).not.toHaveBeenCalled();
  }, 20000);

  it("does not recount the book when playback advances the queued gap", async () => {
    localStorage.setItem(CONTINUOUS_KEY, "1");
    await mountEditor(withReady(250));
    await click(container.querySelector('[data-book-stage="export"]'));
    vi.mocked(summarizeBookStages).mockClear();
    await click(container.querySelector("[data-stage-next]"));
    await click(container.querySelector('[data-block-row="r1"] [data-block-play]'));
    const audio = hoisted.audio[0] as FakeAudio;
    expect(audio).toBeDefined();
    expect(vi.mocked(summarizeBookStages)).not.toHaveBeenCalled();
    await act(async () => { audio.onended?.(); });
    await advance(260);
    expect(vi.mocked(summarizeBookStages)).not.toHaveBeenCalled();
    expect(speechApi.synth).not.toHaveBeenCalled();
  }, 20000);

  it("keeps the familiar simple mode with StepBar and without the book stage strip", async () => {
    localStorage.setItem("speech-simple-mode", "1");
    await mountEditor(withReady(3));
    expect(container.querySelector("[data-book-stage]")).toBeNull();
    const { default: i18n } = await import("../src/lib/i18n");
    expect(container.querySelector(`nav[aria-label="${i18n.t("simple.steps")}"]`)).not.toBeNull();
  });
});
