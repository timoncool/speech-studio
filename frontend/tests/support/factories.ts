import type { Block, SpeechProject, SpeechSettings, Take } from "../../src/lib/speech";

export function take(n: number, overrides: Partial<Take> = {}): Take {
  return structuredClone<Take>({
    n, file: `take-${n}.flac`, duration: 2, seed: n, temperature: 1, key: `k${n}`, created: 0,
    source: "synth", synth_secs: 1, retried: [], qc: null, cost: null, estimate: null,
    text: "one", direction: "", fit_stretch: 1, fit_lead: 0, fit_over: false, ...overrides,
  });
}

export function block(id: string, text: string, takes: Take[] = [], overrides: Partial<Block> = {}): Block {
  return structuredClone<Block>({
    id, speaker: "Анна", voice: null, text, direction: "", pause_ms: null, hidden: false,
    takes, active: takes.length ? takes[0].n : null, pinned: null, error: null, note: "",
    marker: "", start: null, end: null, ...overrides,
  });
}

export function settings(overrides: Partial<SpeechSettings> = {}): SpeechSettings {
  return structuredClone<SpeechSettings>({
    lang: "ru", engine: "higgs", voice: null, pause_same_ms: 300, pause_switch_ms: 600, loudness: "video",
    params: { temperature: 1, top_k: 50, top_p: 0.95, seed_mode: "random", seed: 42, max_tokens: 0, steps: 8, speed: 1 },
    qc: { asr_check: false, strictness: "normal", takes: 1, similarity: false, heuristics: ["defect"] },
    auto_stress: true, normalize: true, normalize_off: [], timeline: false, max_stretch: 1.25,
    lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true, level_pieces: true,
    autoplay: false, cloud_model: "", cloud_voice: "", cloud_values: {}, lang_voices: {}, one_voice: false, ...overrides,
  });
}

export function project(blocks: Block[], overrides: Partial<SpeechProject> = {}): SpeechProject {
  return structuredClone<SpeechProject>({
    kind: "speech", version: 1, name: "Книга", created: 0, settings: settings(),
    cast: {}, chapters: [{ id: "c", title: "", blocks }], dictionary: [], ...overrides,
  });
}
