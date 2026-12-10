/** A presentative studio project for the scenario tests: the shape the window installs, nothing the server would reject. */
import type { Block, Chapter, SpeechProject, Take } from "../../src/lib/speech";
import type { ListenLine, ListenProject, ListenSettings, ListenWord } from "../../src/lib/listen";

export const SPEECH_SETTINGS = { lang: "en", engine: "parakeet", params: {}, voice: null, qc: {} } as unknown as SpeechProject["settings"];

export function take(n: number, file = `take${n}.flac`, key = `key${n}`): Take {
  return { n, file, duration: 1, seed: 0, temperature: 0, key, created: 0, source: "synth", synth_secs: 0, retried: [], qc: null, cost: null, estimate: null, text: "", direction: "", fit_stretch: 1, fit_lead: 0, fit_over: false };
}

export function block(id: string, text: string, extra: Partial<Block> = {}): Block {
  return { id, speaker: "0", voice: null, text, direction: "", pause_ms: null, hidden: false, takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null, ...extra };
}

export function speechProject(id: string, chapters: Chapter[], extra: Partial<SpeechProject> = {}): SpeechProject {
  return { kind: "speech", version: 1, name: `Project ${id}`, created: 0, settings: SPEECH_SETTINGS, cast: {}, chapters, dictionary: [], ...extra };
}

export function chapter(id: string, blocks: Block[]): Chapter {
  return { id, title: "", blocks };
}

const VAD = { threshold: 0.5, hysteresis: 0.15, min_speech_ms: 250, min_silence_ms: 100, pad_ms: 30 };
export const LISTEN_SETTINGS: ListenSettings = { engine: "parakeet", cloud_model: "", lang: "auto", speakers: 2, separate: false, filter: true, prompt: "", denoise: false, denoise_db: 18, vad: VAD };

export function word(text: string, start: number, end: number, cut = false): ListenWord {
  return { text, start, end, cut };
}

export function line(id: string, text: string, words: ListenWord[], extra: Partial<ListenLine> = {}): ListenLine {
  const start = words[0]?.start ?? 0;
  const end = words[words.length - 1]?.end ?? 0;
  return { id, start, end, speaker: "0", text, words, approx: false, flag: null, evidence: null, hidden: false, ...extra };
}

export function listenProject(id: string, lines: ListenLine[], extra: Partial<ListenProject> = {}): ListenProject {
  return {
    kind: "listening", version: 1, name: `Recording ${id}`, created: 0, source: "source.wav", origin: "", duration: 10,
    settings: LISTEN_SETTINGS, speakers: { "0": "Speaker 1" }, lines, fixes: [], reference: "", made: null, recognition: 1, ...extra,
  };
}

/** A picture the merge/normalisation must not change, for equality assertions. */
export const picture = (value: unknown): string => JSON.stringify(value);
