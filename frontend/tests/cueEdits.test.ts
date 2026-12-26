import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import { api } from "../src/lib/api";
import { emptyBlock, planSpeechSplit } from "../src/lib/blockEdits";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { speechApi, type Block, type SpeechProject, type Take } from "../src/lib/speech";

const network = vi.hoisted(() => {
  const fail = vi.fn(() => { throw new Error("Unexpected editor request"); });
  vi.stubGlobal("fetch", fail);
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  return fail;
});
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    i18n: { language: "en" },
    t: (key: string, options?: { n?: number }) => options?.n == null ? key : key + ":" + options.n,
  }),
}));
vi.mock("../src/lib/speech", async (original) => {
  const speech = await original<typeof import("../src/lib/speech")>();
  return { ...speech, speechApi: { ...speech.speechApi, get: vi.fn(), put: vi.fn(), directSpeech: vi.fn(), castChapter: vi.fn() } };
});
vi.mock("../src/lib/cloudConsent", () => ({ askDirector: async () => true, CLOUD_ENGINE_NAMES: {} }));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn(async () => {}) }));
vi.mock("../src/lib/engines", () => ({ isCloudEngine: () => false, useEngines: () => [] }));
vi.mock("../src/lib/voices", async (original) => ({
  ...await original<typeof import("../src/lib/voices")>(),
  useVoices: () => ({ listing: null, error: null }),
}));
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: () => null }));
vi.mock("../src/components/speech/QualityReport", () => ({ QualityButton: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));

const quote = "— Да! — сказала она.";
const reply = { speaker: "Lines", parts: [{ text: "Да!", speech: true }, { text: "сказала она.", speech: false }] };
const prose = (id: string) => ({ ...emptyBlock(id, "Рассказчик", quote), pause_ms: 380 });
const take: Take = {
  n: 1, file: "one.flac", duration: 1, seed: 1, temperature: 1, key: "key", created: 0, source: "synth",
  synth_secs: 1, retried: [], qc: null, cost: null, estimate: null, text: quote, direction: "", fit_stretch: 1,
  fit_lead: 0, fit_over: false,
};
const cues = (): Block[] => [
  { ...prose("first"), start: 0, end: 0.45, speaker: "Анна", voice: "V1", direction: "quiet", engine: "higgs",
    fx: "phone", note: "intro", marker: "red", review: "approved", takes: [take], pinned: 1, active: 1,
    word_notes: [{ quote: "Да!", note: "here", marker: "amber" }] },
  { ...prose("second"), start: 0.45, end: 7.25, speaker: "Пётр", hidden: true },
  { ...prose("third"), end: 9 },
  { ...prose("fourth"), start: 0 },
];
function project(blocks: Block[]): SpeechProject {
  return {
    kind: "speech", version: 1, name: "SRT", created: 1, cast: {}, dictionary: [],
    chapters: [{ id: "c", title: "I", blocks }],
    settings: {
      lang: "ru", engine: "higgs", voice: null, timeline: false, normalize_off: [], cloud_values: {},
      pause_same_ms: 300, pause_switch_ms: 600, loudness: "video", auto_stress: true, normalize: true,
      max_stretch: 1.2, lead_into_silence: true, room_tone: false, breaths: false, continuation: false,
      tidy_pauses: true, level_pieces: true, cloud_model: "", cloud_voice: "",
      qc: { asr_check: false, strictness: "normal", takes: 1, similarity: false },
      params: { temperature: 1, top_k: 50, top_p: 0.95, seed_mode: "random", seed: 42, max_tokens: 0, steps: 8, speed: 1 },
    },
  };
}

let server: SpeechProject;
let root: Root;
let container: HTMLElement;
beforeEach(() => {
  server = project(cues());
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.mocked(speechApi.get).mockImplementation(async () => structuredClone(server));
  vi.mocked(speechApi.put).mockImplementation(async (_, p) => {
    server = structuredClone(p);
    return structuredClone(server);
  });
  vi.mocked(speechApi.directSpeech).mockImplementation(async text =>
    text === quote ? reply : { speaker: "Lines", parts: [{ text, speech: false }] });
  vi.mocked(speechApi.castChapter).mockResolvedValue({ job_id: "cast" });
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  expect(network).not.toHaveBeenCalled();
  vi.clearAllMocks();
});
afterAll(() => vi.unstubAllGlobals());

const open = (pid = "srt") => act(async () => root.render(createElement(ProjectEditor, { pid, onBack: vi.fn() })));
const button = (label: string) => container.querySelector<HTMLButtonElement>('button[aria-label="' + label + '"]')!;
async function split() {
  await act(async () => button("nav.editorMore").click());
  const item = Array.from(container.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'))
    .find(node => node.textContent === "speech.splitSpeech")!;
  await act(async () => item.click());
}
const cast = () => act(async () => button("speech.castCharactersHint").click());
const speaker = (id: string) => container.querySelector<HTMLInputElement>("#block-" + id + ' input[list="speech-speakers"]')!;
function deferred<T>() {
  let resolve!: (answer: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { resolve, promise };
}

describe("direct speech plan", () => {
  it("uses source identities once, counts originals and cannot replay over a split", async () => {
    const original = [...cues(), { ...prose("named"), speaker: "Мария" }, { ...prose("hidden"), hidden: true },
      { ...prose("locked"), takes: [take], active: 1, review: "approved" as const }];
    const p = project([...structuredClone(original), prose("a"), prose("outside")]);
    const plan = await planSpeechSplit(p, [...original.map(b => b.id), "a", "a"], speechApi.directSpeech, () => "tail");
    expect(speechApi.directSpeech).toHaveBeenCalledExactlyOnceWith(quote);
    expect([plan.changed, plan.timed]).toEqual([1, 4]);
    expect(plan.apply(p)).toBe(1);
    const blocks = p.chapters[0].blocks;
    expect(blocks.slice(0, original.length)).toStrictEqual(original);
    expect(blocks.slice(original.length).map(b => [b.id, b.speaker, b.text, b.pause_ms])).toEqual([
      ["a", "Lines", "Да!", null], ["tail", "Рассказчик", "сказала она.", 380], ["outside", "Рассказчик", quote, 380],
    ]);
    expect(plan.apply(p)).toBe(0);
  });

  it.each([{ id: "new" }, { speaker: "Вера" }, { text: "edited" }, { end: 0 }, { start: 0 }, { direction: "new" },
    { hidden: true }, { review: "approved" }, { voice: "V1" }, { takes: [take], pinned: 1 }, { marker: "red" }])(
    "rejects the entire batch if a pending source changes: %j", async change => {
      const p = project([prose("a"), prose("b")]);
      const waiting = deferred<typeof reply>();
      vi.mocked(speechApi.directSpeech).mockReturnValueOnce(waiting.promise);
      let id = 0;
      const pending = planSpeechSplit(p, null, speechApi.directSpeech, () => "tail" + ++id);
      Object.assign(p.chapters[0].blocks[1], change);
      const before = structuredClone(p);
      waiting.resolve(reply);
      const plan = await pending;
      expect(plan.matches(p)).toBe(false);
      expect(plan.apply(p)).toBe(0);
      expect(p).toStrictEqual(before);
    });

  it("rejects a reused block id in another chapter and refuses generated id collisions", async () => {
    const p = project([prose("a")]);
    const plan = await planSpeechSplit(p, null, speechApi.directSpeech, () => "tail");
    p.chapters[0].id = "new";
    expect(plan.apply(p)).toBe(0);
    await expect(planSpeechSplit(p, null, speechApi.directSpeech, () => "a")).rejects.toThrow();
    expect(p.chapters[0].blocks).toEqual([prose("a")]);
  });
});

describe("project editor with imported cues", () => {
  it("never requests, saves or creates undo for a timed-only selection", async () => {
    server.settings.timeline = true;
    await open();
    await split();
    expect(container.textContent).toContain("speech.timedSplitSkipped:4");
    expect(speechApi.directSpeech).not.toHaveBeenCalled();
    expect(button("speech.undo").disabled).toBe(true);
    await cast();
    expect(speechApi.put).not.toHaveBeenCalled();
    expect(speechApi.castChapter).toHaveBeenCalledExactlyOnceWith("srt", "c");
  });

  it("splits adjacent prose once, waits for its save before casting, and reopens with identical cues", async () => {
    const original = structuredClone(server.chapters[0].blocks);
    server.chapters[0].blocks.push(prose("a"));
    const waiting = deferred<typeof reply>();
    vi.mocked(speechApi.directSpeech).mockReturnValueOnce(waiting.promise);
    await open();
    await split();
    await split();
    expect(speechApi.directSpeech).toHaveBeenCalledTimes(1);
    expect(container.textContent).not.toContain("speech.splitSpeechDone");
    await act(async () => waiting.resolve(reply));
    expect(container.textContent).toContain("speech.splitSpeechDone:1");
    expect(container.textContent).toContain("speech.timedSplitSkipped:4");
    expect(button("speech.undo").disabled).toBe(false);
    const saved = deferred<SpeechProject>();
    vi.mocked(speechApi.put).mockReturnValueOnce(saved.promise);
    await cast();
    expect(speechApi.put).toHaveBeenCalledTimes(1);
    expect(speechApi.castChapter).not.toHaveBeenCalled();
    server = structuredClone(vi.mocked(speechApi.put).mock.calls[0][1]);
    const rows = server.chapters[0].blocks;
    expect(rows.slice(0, 4)).toStrictEqual(original);
    expect(rows.slice(4).map(b => b.text)).toEqual(["Да!", "сказала она."]);
    expect(new Set(rows.map(b => b.id)).size).toBe(6);
    vi.mocked(speechApi.castChapter).mockImplementationOnce(async () => {
      rows[4].speaker = "Ирина";
      return { job_id: "cast" };
    });
    await act(async () => saved.resolve(structuredClone(server)));
    expect(speechApi.castChapter).toHaveBeenCalledExactlyOnceWith("srt", "c");
    await open("other");
    await open();
    expect(speaker("a").value).toBe("Ирина");
    expect(speaker("first").value).toBe("Анна");
    await split();
    expect(button("speech.undo").disabled).toBe(true);
    expect(speechApi.directSpeech).toHaveBeenLastCalledWith("сказала она.");
    expect(speechApi.put).toHaveBeenCalledTimes(1);
    expect(rows.slice(0, 4)).toStrictEqual(original);
  });

  it("does not save the first answer when the second failed", async () => {
    server = project([prose("a"), prose("b")]);
    vi.mocked(speechApi.directSpeech).mockResolvedValueOnce(reply).mockRejectedValueOnce(new Error("second failed"));
    await open();
    await split();
    expect(container.textContent).toContain("second failed");
    expect(container.textContent).not.toContain("speech.splitSpeechDone");
    expect(button("speech.undo").disabled).toBe(true);
    await cast();
    expect(speechApi.put).not.toHaveBeenCalled();
  });

  it("does not start a cast over an unsaved split", async () => {
    server.chapters[0].blocks.push(prose("a"));
    await open();
    await split();
    vi.mocked(speechApi.put).mockRejectedValueOnce(new Error("save refused"));
    await cast();
    expect(container.textContent).toContain("save refused");
    expect(speechApi.castChapter).not.toHaveBeenCalled();
    expect(speaker("a").value).toBe("Lines");
    expect(server.chapters[0].blocks).toStrictEqual([...cues(), prose("a")]);
  });

  it.each(["pid", "reload", "speaker"])("drops pending answers after %s changes even with matching text", async change => {
    server = project([prose("a"), prose("b")]);
    const waiting = deferred<typeof reply>();
    vi.mocked(speechApi.directSpeech).mockReturnValueOnce(waiting.promise);
    await open();
    await split();
    if (change === "pid") await open("new");
    if (change === "reload") {
      await act(async () => {
        window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "srt", by: "agent" } }));
      });
    }
    if (change === "speaker") {
      await act(async () => {
        const field = speaker("a");
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, "Анна");
        field.dispatchEvent(new Event("input", { bubbles: true }));
      });
    }
    await act(async () => waiting.resolve(reply));
    expect(speechApi.directSpeech).toHaveBeenCalledTimes(1);
    expect(container.textContent).not.toContain("speech.splitSpeechDone");
    expect(speaker("a").value).toBe(change === "speaker" ? "Анна" : "Рассказчик");
    expect(button("speech.undo").disabled).toBe(change !== "speaker");
    await cast();
    expect(speechApi.put).toHaveBeenCalledTimes(change === "speaker" ? 1 : 0);
    expect(server.chapters[0].blocks).toHaveLength(2);
  });
});
