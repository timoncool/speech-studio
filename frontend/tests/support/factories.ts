/** Projects for the save/merge/recovery scenarios: the shape the window installs, nothing the server would reject. */
import type { Block, Chapter, SpeechParams, SpeechProject, SpeechSettings, Take } from "../../src/lib/speech";
import type { ListenLine, ListenProject, ListenSettings, ListenWord } from "../../src/lib/listen";

export function params(over: Partial<SpeechParams> = {}): SpeechParams {
  return { temperature: 1, top_k: 50, top_p: 0.95, seed_mode: "random", seed: 42, max_tokens: 0, steps: 8, speed: 1, ...over };
}

export function speechSettings(over: Partial<SpeechSettings> = {}): SpeechSettings {
  return {
    lang: "en", engine: "higgs", params: params(), voice: null, pause_same_ms: 300, pause_switch_ms: 600, loudness: "video",
    qc: { asr_check: false, strictness: "normal", takes: 1, similarity: false, heuristics: ["defect"] },
    auto_stress: true, normalize: true, normalize_off: [], timeline: false, max_stretch: 1.25, lead_into_silence: true,
    room_tone: false, breaths: false, continuation: false, tidy_pauses: true, level_pieces: true, autoplay: false,
    cloud_model: "", cloud_voice: "", cloud_values: {}, lang_voices: {}, one_voice: false, ...over,
  };
}

export function take(n: number, over: Partial<Take> = {}): Take {
  return {
    n, file: `take-${n}.flac`, duration: 2, seed: n, temperature: 1, key: `key${n}`, created: 0, source: "synth",
    synth_secs: 1, retried: [], qc: null, cost: null, estimate: null, text: "one", direction: "", fit_stretch: 1,
    fit_lead: 0, fit_over: false, ...over,
  };
}

export function block(id: string, input: Partial<Block> | string = {}, extra: Partial<Block> = {}): Block {
  const over = typeof input === "string" ? { text: input, ...extra } : input;
  return {
    id, speaker: "Anna", voice: null, text: id, direction: "", pause_ms: null, hidden: false, takes: [],
    active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null, ...over,
  };
}

export function chapter(id: string, blocks: Block[], title = ""): Chapter {
  return { id, title, blocks };
}

export function speechProject(input: Partial<SpeechProject> | string = {}, chapters: Chapter[] = [], extra: Partial<SpeechProject> = {}): SpeechProject {
  const over = typeof input === "string" ? { name: `Project ${input}`, chapters, ...extra } : input;
  return {
    kind: "speech", version: 1, name: "Book", created: 0, settings: speechSettings(), cast: {},
    chapters: [chapter("c1", [])], dictionary: [], ...over,
  };
}

export const LISTEN_SETTINGS: ListenSettings = {
  engine: "parakeet", cloud_model: "", lang: "auto", speakers: 2, separate: false, filter: true, prompt: "",
  denoise: false, denoise_db: 18, vad: { threshold: 0.5, hysteresis: 0.15, min_speech_ms: 250, min_silence_ms: 100, pad_ms: 30 },
};

export function word(text: string, start: number, end: number, cut = false): ListenWord {
  return { text, start, end, cut };
}

export function line(id: string, text: string, words: ListenWord[], over: Partial<ListenLine> = {}): ListenLine {
  return {
    id, start: words[0]?.end ?? 0, end: words[words.length - 1]?.end ?? 0, speaker: "0", text, words,
    approx: false, flag: null, evidence: null, hidden: false, ...over,
  };
}

export function listenProject(input: Partial<ListenProject> | string = {}, lines: ListenLine[] = [], extra: Partial<ListenProject> = {}): ListenProject {
  const over = typeof input === "string" ? { name: `Recording ${input}`, lines, recognition: 1, ...extra } : input;
  return {
    kind: "listening", version: 1, name: "Recording", created: 0, source: "source.wav", origin: "", duration: 10,
    settings: LISTEN_SETTINGS, speakers: { "0": "Speaker 1" }, lines: [], fixes: [], reference: "", made: null, ...over,
  };
}

/** A picture the merge/recovery must not change, for equality assertions. */
export const picture = (value: unknown): string => JSON.stringify(value);
