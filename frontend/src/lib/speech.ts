import { ApiError, BASE, WINDOW_ID, apiFetch, coded, postCoded, putDictionary, sendCoded, getCoded, getCodedPolled, snapshotRev, type VoiceAge, type VoiceGender } from "./api";
import type { Performance } from "./performance/types";
import type { ProfileSelection } from "./modelRoutes";
import type { VoiceListing } from "./api";

export type ManagedTakeState = { block_id: string; take: number; plan_id: string; recipe_hash: string; managed: boolean; reason?: string };
export type UnlinkBody = { request_id: string; expected_revision: number; take: number; plan_id: string; recipe_hash: string; confirmed: true };
export type UnlinkTransport = (pid: string, bid: string, body: UnlinkBody) => Promise<{ unlinked: true; block_id: string; take: number }>;

// A missing projection on a performance book is not proof that the take is free.
export function managedTakeProjection(project: SpeechProject, blockId: string, take: number): ManagedTakeState | null | undefined {
  if (!Array.isArray(project._managed_takes)) return project.performance || project._managed_takes !== undefined ? undefined : null;
  let result: ManagedTakeState | null = null;
  for (const entry of project._managed_takes) {
    if (entry.block_id !== blockId || entry.take !== take) continue;
    if (result || typeof entry.managed !== "boolean" || !entry.plan_id?.trim() || !entry.recipe_hash?.trim()) return undefined;
    result = entry;
  }
  return result;
}

// Explicit unlink releases the editor lock without removing the server's provenance entry.
export function managedTakeState(project: SpeechProject, blockId: string, take: number): ManagedTakeState | null | undefined {
  const entry = managedTakeProjection(project, blockId, take);
  return entry?.managed === false && entry.reason === "unlinked" ? null : entry;
}

export type Alignment = { target: string; source: string; baseline_wpm: number | null };
export type DramaMode = "plain" | "ipa" | "compat";
export type DramaPreview = {
  id: string; mode: DramaMode; source: string; engine_text: string;
  expected_effective_text: string | null; available: boolean; reason: string | null;
  dll_sha256: string | null; delivery: null; quality: null;
};
type DramaReceipt = {
  schema: string; pid: string; mode: DramaMode; id: string; wire: string; dll_version: string;
  expected_effective_text: string; delivery: string; effective_text: null; quality: null;
};
export type Take = {
  /** Actual rendering model tag; older imported takes may omit it. */
  engine?: string;
  drama_ipa_receipt?: DramaReceipt;
  voice?: string;
  comparison?: { pair: string; index: number; side: AbSide };
  origin?: { status: string; voice?: { kind: string } };
  alignment_trial?: { link: Alignment | null; inputs: string; audio: string };
  matched_audio?: string;
  n: number; file: string; duration: number; seed: number; temperature: number; key: string; created: number;
  source: string; synth_secs: number; retried: string[];
  qc: QcCheck | null; cost: number | null; estimate: number | null; text: string; direction: string; fit_stretch: number; fit_lead: number; fit_over: boolean; first_ms?: number;
  /** The tempo the engine wrote the take at, a multiple of the normal one: a fragment of this take is voiced at it too. */
  native_speed?: number;
  /** The part of the take the project uses when its edges were moved on the waveform; the file stays whole. */
  cut?: [number, number] | null;
};
export type QcCheck = { text_checked: boolean; wer: number; words: number; inserted: number; deleted: number; substituted: number; heard: string; passed: boolean; similarity: number | null; similar: boolean | null; issues: QcIssue[];
  /** What does not redo the take: loudness off the voice, noise in pauses, `listen`, suspects recognition cleared. */
  notes?: QcNote[]; off?: WordOp[];
  /** The words heard, each with its start and end in the take. */
  timed?: [string, number, number][] };
/** A word the check found said otherwise: missed (`deleted`), extra (`inserted`) or another (`substituted`), as the server compared them. */
export type WordOp = { op: "same" | "inserted" | "deleted" | "substituted"; expected: string | null; heard: string | null };
export type QcNote = "loud" | "quiet" | "pause_noise" | "listen" | "too_long" | "too_short" | "edge" | "long_pause" | "little_speech" | "audio_repeat";
export type QcIssue = "tail" | "stretched" | "gap" | "repeat" | "noise" | "garbled" | "runaway" | "cutoff" | "silence" | "hum" | "clipping" | "whistle" | "click";
export type QcSettings = { asr_check: boolean; strictness: "strict" | "normal" | "lenient"; takes: number; similarity: boolean; heuristics?: string[] };
/** The checks of a take's sound (Game Dub's on Google takes), in the order the settings list them; the last two are costly. */
export const SOUND_CHECKS = ["defect", "clipping", "length", "edge", "long_pause", "little_speech", "loudness", "pause_noise", "audio_repeat", "whistle"] as const;
export const COSTLY_SOUND_CHECKS: readonly string[] = ["audio_repeat", "whistle"];
export type Block = {
  match_previous?: Alignment;
  id: string; speaker: string; voice: string | null; text: string; direction: string; pause_ms: number | null; cut_previous?: boolean; engine?: string | null;
  hidden: boolean; takes: Take[]; active: number | null; pinned: number | null; error: { key: string; text: string } | null;
  note: string; marker: Marker | ""; start: number | null; end: number | null;
  /** Blind comparisons of engines on this block. */
  ab?: AbVote[];
  /** The block's own reference clip in the project's refs instead of a voice; whole continues the clip's speech. */
  own_ref?: OwnRef | null;
  /** Notes on words of the block: the quoted words, the note and a marker colour; never read aloud. */
  word_notes?: WordNote[];
  /** Review: approved (its text closed, "voice all again" keeps it) or to fix; empty — not reviewed. */
  review?: Review;
  approved_take?: number | null;
  approved_take_inferred?: boolean;
  /** The block's language when it is not the project's; empty — the project's. */
  lang?: string;
  /** The block's own sampling, over its speaker's and the project's. */
  params?: SpeechParams | null;
  /** Missing keeps params.seed; null follows the project, not the speaker. */
  seed_override?: number | null;
  /** The block's voice effect: one of VOICE_FX, `none` to take its speaker's off, empty for its speaker's. */
  fx?: string;
  /** The clip's montage from the track editor; the take file stays as it is. */
  mix?: Mix;
};
/** Gain in dB and fades in seconds over the part of the take the clip keeps. */
export type Mix = { gain_db: number; fade_in: number; fade_out: number };
export const FLAT_MIX: Mix = { gain_db: 0, fade_in: 0, fade_out: 0 };
export const MIX_GAIN_DB = [-40, 24] as const;
export const isFlat = (m: Mix | undefined) => !m || (m.gain_db === 0 && m.fade_in === 0 && m.fade_out === 0);
export type Review = "" | "approved" | "fix";
export type WordNote = { quote: string; note: string; marker: Marker | "" };
export type OwnRef = { file: string; text: string; whole: boolean };
export type Marker = "red" | "amber" | "green" | "blue" | "violet";
export const MARKERS: Record<Marker, string> = { red: "#ff6b6b", amber: "#ffc46b", green: "#7ee0c3", blue: "#4cc2ff", violet: "#b8a4ff" };
export type Chapter = { id: string; title: string; blocks: Block[] };
export type SeedMode = "fixed" | "random" | "inc" | "dec";
export type NextSeed = { base: number; mode: "inc" | "dec"; take: number; seed: number };
export type SpeechProfile = ProfileSelection & { targetId?: string };
export type VoxChoice = { mode: "inherit" } | { mode: "off" } | { mode: "use"; adapter_id: string; scale?: number };
export const MAT3 = "mat-tts-v3";
export const MAT_CAM = "mat-tts-v3-campplus";
export const matChoices = {
  gender: ["any", "male", "female"],
  emotion: ["neutral", "happy", "angry", "sad", "surprised", "fear", "ironic", "disgust"],
  style: ["normal", "whisper", "shout", "cheerful", "calm", "tense", "sarcastic", "tender"],
  ref_mode: ["auto", "speaker_only", "always_ref"],
} as const;
export type MatOptions = { [K in keyof typeof matChoices]?: typeof matChoices[K][number] } & { prev_text?: string };

export function matReady(engine: EngineCaps | undefined) {
  return engine?.id === MAT3 && engine.unavailable === null && engine.languages?.length === 1
    && engine.languages[0] === "ru" && engine.clone === "timbre" && engine.streaming
    && engine.presets?.length === 0 && engine.seed_modes?.includes("fixed");
}

export type SpeechParams = {
  mat3?: MatOptions;
  voxcpm_adapter?: VoxChoice;
  inherit_sampling?: boolean;
  model_profile?: SpeechProfile; temperature: number; top_k: number; top_p: number; seed_mode: SeedMode; seed: number; max_tokens: number; steps: number; speed: number;
};

export function referenceProblem(listing: VoiceListing, voice: string | null) {
  const matches = listing.voices.filter(item => item.name === voice);
  const entry = matches[0];
  if (matches.length !== 1 || !entry.audio || entry.size <= 0 || entry.card.kind === "preset"
    || !entry.audio_revision || listing.broken.some(item => item.name === voice)) return "speech.engineNeedsLibraryVoice";
  if (!entry.transcript?.trim()) return "speech.voiceTranscriptRequired";
  return null;
}

export function sameSpeechProfile(a?: SpeechProfile | null, b?: SpeechProfile | null) {
  if (!a || !b) return a == null && b == null;
  return a.route_id === b.route_id && a.targetId === b.targetId &&
    (["session", "request"] as const).every(scope => a[scope] && b[scope] &&
      Object.keys(a[scope]).length === Object.keys(b[scope]).length &&
      Object.entries(a[scope]).every(([key, value]) => b[scope][key] === value));
}
export type ParamSpec = { key: "temperature" | "top_k" | "top_p" | "max_tokens" | "steps" | "speed"; kind: "float" | "int"; min: number; max: number; step: number; default: number };
export type EnginePreset = { id: string; name: string; gender: "female" | "male"; native: string; description: string };
export type EngineCaps = {
  id: string; name: string; languages: string[]; params: ParamSpec[]; seed_modes: SeedMode[]; tag_format: string;
  /** Expression tags by category; `scope` wraps a span (`<whisper>…</whisper>`), the rest go at a position. */
  tags: [string, string[]][];
  /** Tag categories and values that go at the start of the sentence; the rest go at a position. */
  sentence_tags: string[];
  /** Tag categories followed, with no space, by the sound's onomatopoeia: `<|sfx:laughter|>Ha-ha,`. */
  glued_tags: string[];
  /** The block's direction reaches the engine. */
  direction: boolean;
  /** The direction reaches the engine only with its own voices (`presets`). */
  direction_presets_only: boolean;
  clone: string; continuation: boolean; streaming: boolean; deterministic_seed: boolean; max_chars: number;
  reads: { stress: boolean; yo: boolean; phonemes: boolean; accent: boolean };
  presets: EnginePreset[];
  needs_voice: boolean;
  /** Clones only from a reference with its text. */
  ref_text_required: boolean;
  /** Its own longest reference, below the studio's setting; null — the setting. */
  ref_max_secs: number | null;
  unavailable: string | null;
};
export type Loudness = "off" | "video" | "podcast" | "acx";
export type SpeechSettings = {
  drama_ipa_mode?: DramaMode;
  lang: string; engine: string; params: SpeechParams; voice: string | null;
  pause_same_ms: number; pause_switch_ms: number; loudness: Loudness; qc: QcSettings; auto_stress: boolean; normalize: boolean;
  /** Groups of the normalizer left as written: numbers, dates, time, money, phones, web, codes, roman. */
  normalize_off: string[];
  timeline: boolean; max_stretch: number; lead_into_silence: boolean; room_tone: boolean; breaths: boolean; continuation: boolean; tidy_pauses: boolean; level_pieces: boolean;
  /** Plays the result when a voicing run ends: the block it voiced, or the whole project from the first voiced block. */
  autoplay?: boolean; export_name?: string; clip_name?: string; cloud_model: string; cloud_voice: string; cloud_values: Record<string, unknown>;
  /** The voice of each language a block is in when it is not the project's. */
  lang_voices?: Record<string, string>;
  one_voice?: boolean;
};
export type AcxReport = { passed: boolean; checks: { name: "rms" | "peak" | "noise_floor" | "head" | "tail" | "inner_silence" | "length"; value: number; passed: boolean }[] };
export type DictKind = "word" | "regex" | "phonemes";
export type DictEntry = {
  id: string; enabled: boolean; kind: DictKind; find: string; say: string; case_sensitive: boolean; whole_word: boolean;
  lang: string; voice: string; engine: string; note: string; source: string;
  /** Checked by ear: approved, fix, or empty when not checked. */
  review?: "" | "approved" | "fix";
};
export type PrepLayer = "ssml" | "dictionary" | "normalizer" | "stress" | "engine";
export type PrepStep = { layer: PrepLayer; rule: string; from: string; to: string };
export type Prepared = {
  text: string; engine_text: string; steps: PrepStep[]; unknown: string[];
  ignored: { accent: boolean; phonemes: boolean; stress: boolean; unknown_tags: string[] };
  ignored_phonemes: string[]; broken: [string, string][];
};
export type UnknownWord = { word: string; count: number; why: "unread" | "no_stress" };
export type BlockState = "pending" | "ready" | "stale" | "failed" | "skipped";
export type SpeechProject = {
  kind: "speech"; version: number; name: string; created: number; settings: SpeechSettings;
  performance?: Performance; reading_revisions?: Record<string, string>; _managed_takes?: ManagedTakeState[];
  cast: Record<string, string>; cast_engines?: Record<string, string>;
  /** A speaker's own sampling, over the project's. */
  cast_params?: Record<string, SpeechParams>; chapters: Chapter[]; dictionary: DictEntry[];
  /** What is known of each character for picking its voice. */
  characters?: Record<string, { gender?: VoiceGender; age?: VoiceAge }>;
  /** Each character's voice effect, when it has one. */
  cast_fx?: Record<string, string>;
  /** A project made from a book: its title, author and cover file. */
  book?: { title: string; author: string; cover: string | null } | null;
  status?: Record<string, { state: BlockState; key: string; fit?: "fits" | "tight" | "impossible"; next_seed?: NextSeed }>;
  /** The book's or the play's own tracks beside the voices, mixed into the export. */
  tracks?: Track[];
};
/** A sound on a track: a file of the project's media, its start on the export's scale, the part kept, its montage. */
export type TrackClip = { id: string; file: string; label: string; start: number; duration: number; cut: [number, number] | null; mix?: Mix; source?: { studio: string; song: string; values: Record<string, unknown> } };
export type Track = { id: string; name: string; gain_db: number; muted: boolean; clips: TrackClip[] };
export type MusicStudio = { id: string; name: string; page: string; running: boolean; fields: import("./cloud").CloudField[] };
export type ProjectCard = { pid: string; kind: string; name: string; mtime: number; created?: number; blocks?: number; ready?: number; dictionary_error?: string };
export type ExportFormat = "wav" | "flac" | "mp3" | "ogg" | "m4a" | "m4b";
/** The export's sample rate, bit depth (WAV, FLAC) and bitrate (MP3, OGG, M4A); unset — the format's own. */
export type ExportQuality = { sample_rate?: number; bits?: number; kbps?: number };
export const EXPORT_FORMATS: ExportFormat[] = ["wav", "flac", "mp3", "ogg", "m4a", "m4b"];
export type StressWord = {
  start: number; end: number; word: string;
  source: "manual" | "dictionary" | "model" | "omograph" | "yo" | "homograph" | "small" | "morph"
    | "custom" | "clitic" | "ngram" | "case" | "patch" | "skip" | "single" | "prep_shift";
  variants?: [string, number][]; doubt: boolean; yo_choice?: string;
};
export type StressResult = { text: string; words: StressWord[]; russian: boolean };
export type BookPreview = {
  id: string; title: string; author: string; lang: string; cover: boolean;
  chapters: { index: number; title: string; chars: number; est_secs: number; head: string; skip: "cover" | "front" | "toc" | "empty" | null }[];
  /** Footnote marks and site addresses taken out of the text. */
  removed: { notes: number; links: number };
  /** The names the text shows, the most frequent first. */
  names: { name: string; count: number }[];
};
export type BookRemoval = { id: string; kind: "note" | "link"; offset: number; order: number; text: string; before: string; after: string };
export const newBookRequest = () => ({ id: crypto.randomUUID(), controller: new AbortController() });
export type BookRequest = ReturnType<typeof newBookRequest>;
export type HistoryTake = {
  pid: string; project: string; block: string; speaker: string; text: string; n: number; file: string; created: number;
  duration: number; synth_secs: number; rtf: number; seed: number; temperature: number; top_k: number; top_p: number; max_tokens: number;
  voice: string; engine: string; source: string; wer: number | null; active: boolean; first_ms: number | null;
};
export type QueuedSynth = { n: number; added: number; scope: { ids: string[] | null; from: string | null; force: boolean; seed: number | null } };
/** The engine that voices a block: its own, its speaker's, the project's. */
/** The voice effects carried over from Game Dub. */
export const VOICE_FX = ["radio", "phone", "loudspeaker"] as const;
/** The effect a block sounds through: its own, else its speaker's; null — none. */
export const fxOf = (p: SpeechProject, b: Block): string | null => {
  const fx = b.fx || p.cast_fx?.[b.speaker] || "";
  return fx && fx !== "none" ? fx : null;
};
export const engineOf = (p: SpeechProject, b: Block) => (p.settings.one_voice ? p.settings.engine : b.engine || p.cast_engines?.[b.speaker] || p.settings.engine);
/** What rebuilding a book project from its edited source keeps, adds and drops. */
export type RebuildStats = { kept: number; added: number; dropped: number; dropped_voiced: number };
/** A built audio file of a Speech project, with the recipe of how it was made when one is beside it. */
export type Render = { pid: string; project: string; file: string; bytes: number; mtime: number; recipe: string | null };
/** What a recipe says about one block of a render. */
export type RecipeBlock = { block: string; speaker: string; text: string; take: number; engine: string; voice: string; seed: number; temperature: number; wer: number | null; start?: number };

/** Something that would go wrong voicing a block (`error`) or not be read as written (`warn`). */
export type LintIssue = { block: string; level: "error" | "warn"; kind: string; detail: unknown };

/** The voice a block speaks with: its own, its language's, its speaker's, the project's; with one voice the project's. */
export const voiceOf = (p: SpeechProject, b: Block) => p.settings.one_voice ? p.settings.voice || null :
  b.voice || (b.lang && b.lang !== p.settings.lang ? p.settings.lang_voices?.[b.lang] : null) || p.cast[b.speaker] || p.settings.voice || null;
export type TimelineBlock = { block: string; speaker: string; start: number; end: number; voiced: boolean; overlap: { with: string; secs: number } | null; cut_previous: boolean;
  forecast?: { source: "voice" | "table"; seconds: number; samples: number; spread?: number; available?: number; overflow?: boolean };
  /** The block before it in the export, its take file, the take's whole length, the part kept and the clip's montage. */
  prev: string | null; take: string | null; take_secs: number | null; cut: [number, number] | null; mix: Mix };
export type ExportProblem = { block: string; state: BlockState | "missing" | "modified" | "duration" };
export type ExportSource = {
  engine?: string; model?: string; weights_version?: string; weights_digest?: string; app_version?: string;
  voice_kind?: string; reference_id?: string; restriction?: string;
  state: "known" | "partial" | "unknown"; kept: boolean; count: number;
};
export type ExportCheck = { problems: ExportProblem[]; sources?: ExportSource[] };
export type ExportPart = {
  file: string; duration: number; chapter?: string | null; chapter_number?: number | null; chapter_title?: string | null;
  part_number?: number | null; acx?: AcxReport | null;
  subtitles?: string; subtitle_files?: string[]; table?: string | null; player?: string | null;
  recipe?: string | null; timings?: string; chapters?: string | null;
};
export type EpubSync = "word" | "phrase" | "mixed";
export type ExportBookResult = { file: string; manifest: string; duration: number; sync: EpubSync; sources_file?: string };
export type ExportAudioResult = { sources_file?: string } & ((ExportPart & {
  parts?: ExportPart[] | null; stems?: string | null; stems_float?: string | null; manifest?: string; skipped?: number;
}) | { files: string[]; recipe?: string; parts?: ExportPart[]; duration?: number; acx?: AcxReport | null; skipped?: number });
export type ExportResult = ExportAudioResult | ExportBookResult;
export type ExportScope = { kind: "project" } | { kind: "blocks"; ids: string[] } | { kind: "range"; first: string; last: string };
export type ExportRetry = { export_id: string; part_index: number };
export type ExportProgress = ExportRetry & { part_total: number; part: ExportPart };

/** How the voicing sounds by the check of the active takes; `light` by the share of checked takes that passed. */
/** A side of a blind comparison: an engine, a voice (null — the block's) and the take it made. */
export type AbSide = { engine: string; voice: string | null; take: number; model_profile?: SpeechProfile };
/** `picked` is the index of the side chosen, null when no difference was heard. */
export type AbVote = { sides: AbSide[]; picked: number | null };
type AbResultSide = AbSide & { voice: string; check: QcCheck | null };
export type AbPair = { comparison_token: string; sides: AbResultSide[] };

export function confirmedPair(result: unknown, requested: Omit<AbSide, "take">[]): AbPair | null {
  if (!result || typeof result !== "object" || !("comparison_token" in result)
    || typeof result.comparison_token !== "string" || !result.comparison_token.startsWith("engine-")
    || !("takes" in result) || !Array.isArray(result.takes) || result.takes.length !== 2
    || !("sides" in result) || !Array.isArray(result.sides) || result.sides.length !== 2) return null;
  const { takes, sides, comparison_token } = result;
  if (takes[0] === takes[1] || !takes.every(n => Number.isSafeInteger(n) && n > 0)) return null;
  for (const [index, side] of sides.entries()) {
    const input = requested[index];
    if (!input || side?.take !== takes[index] || side.engine !== input.engine || typeof side.voice !== "string"
      || (input.voice !== null && side.voice !== input.voice)
      || !sameSpeechProfile(input.model_profile, side.model_profile)
      || (side.check !== null && typeof side.check?.passed !== "boolean")) return null;
  }
  return { comparison_token, sides };
}
export type QualityLight = "green" | "amber" | "red" | "none";
export type QualityTake = { block: string; chapter: string; speaker: string; take: number; text: string; heard: string; off?: WordOp[]; text_checked: boolean; wer: number; passed: boolean; issues: QcIssue[]; notes: QcNote[]; similarity: number | null; similar: boolean | null };
export type ReferenceHint = { block: string; take: number; kind: "possible" | "listen"; take_range?: [number, number]; reference?: { name: string; revision: string; range: [number, number] } };
export type ReferenceBindingFailure = "unknown_file";
export type QualityReport = { total: number; ready: number; checked: number; passed: number; failed: number; unchecked: string[]; light: QualityLight; green: number; amber: number; worst: QualityTake[]; reference_hints?: ReferenceHint[] };

function putProject(pid: string, project: SpeechProject, base?: number) {
  // The dictionary is managed by its own writer. The editor holds only a placeholder.
  const { status: _status, _managed_takes, dictionary: _dictionary, ...body } = project;
  void _dictionary;
  void _status;
  void _managed_takes;
  return sendCoded<SpeechProject>("PUT", `/projects/${pid}`, body, base === undefined ? undefined : { "x-project-rev": String(base) })
    .then(saved => {
      // Preserve the revision-bearing object even for a server echoing a thin request.
      saved.dictionary ??= [];
      return saved;
    });
}

function sameReference(left: OwnRef | null | undefined, right: OwnRef) {
  return left?.file === right.file && left.text === right.text && left.whole === right.whole;
}

export const speechApi = {
  list: (signal?: AbortSignal) => getCoded<{ projects: ProjectCard[] }>("/projects", signal),
  podcast: (body: { topic: string; speakers: { name: string; manner: string }[]; minutes: number; lang: string; name?: string }) => postCoded<{ job_id: string }>("/projects/podcast", body),
  castChapter: (pid: string, chapter: string) => postCoded<{ job_id: string }>(`/projects/${pid}/cast`, { chapter }),
  enrich: (pid: string, ids: string[] | null, mode: "tags" | "punctuation" | "rewrite" = "tags", instruction?: string) => postCoded<{ job_id: string }>(`/projects/${pid}/enrich`, { ...(ids ? { ids } : {}), mode, instruction }),
  /** The director writes what comes next in the project's script; the job's result is the lines to add. */
  extend: (pid: string, minutes: number, direction: string) => postCoded<{ job_id: string }>(`/projects/${pid}/extend`, { minutes, direction }),
  create: (body: { name?: string; corpus: "ru_drama_ipa"; drama_ipa_mode: DramaMode; key: string } |
    { name?: string; text: string; corpus?: "ru_hard" | "ru_acting" | "zh_acting" | "zh_acting_holdout" | "ru_prosody"; voice?: string | null; lang?: string; split?: "paragraphs" | "lines" | "blank" | "markers"; files?: { name: string; text: string }[]; engine?: string; key?: string; block_chars?: number }) => postCoded<{ project_id: string; project: SpeechProject }>("/projects", body),
  dramaPreview: (pid: string, bid: string, revision: number) =>
    sendCoded<DramaPreview>("POST", "/text/drama-ipa/preview", { pid, bid }, { "x-project-rev": String(revision) }),
  get: (pid: string) => getCoded<SpeechProject>(`/projects/${pid}`),
  /** The project as the server holds it, read to decide what to play: it does not become the window's copy and does not
   * move the revision that copy is at. The read goes around the wrapping fetch of `api` exactly so that its answer's
   * revision is not remembered as the window's own. */
  peek: (pid: string) => globalThis.fetch(`${BASE}/projects/${pid}`, { headers: { "x-speech-window": WINDOW_ID } }).then(coded<SpeechProject>),
  put: async (pid: string, project: SpeechProject, base?: number) => {
    // New IDs are sanitized on creation. Assign their existing project reference only
    // against the revision that created them, never against a later editor snapshot.
    const copies = new Map<string, OwnRef>();
    for (const chapter of project.chapters) for (const block of chapter.blocks) {
      if (block.own_ref && !block.match_previous && !block.takes.length) copies.set(block.id, { ...block.own_ref });
    }
    const saved = await putProject(pid, project, base);
    if (!copies.size) return saved;
    const rows = saved.chapters.flatMap(chapter => chapter.blocks);
    const assignments = new Map<string, OwnRef>();
    for (const row of rows) {
      const reference = copies.get(row.id);
      if (!reference || row.own_ref || row.match_previous || row.takes.length) continue;
      assignments.set(row.id, reference);
    }
    if (!assignments.size) return saved;
    const revision = snapshotRev(saved);
    if (revision === undefined) throw new ApiError("invalid_revision", "x-project-rev");
    const chapters = saved.chapters.map(chapter => ({ ...chapter, blocks: chapter.blocks.map(block =>
      assignments.has(block.id) ? { ...block, own_ref: assignments.get(block.id) } : block) }));
    const updated = await putProject(pid, { ...saved, chapters }, revision);
    for (const chapter of updated.chapters) for (const block of chapter.blocks) {
      const reference = assignments.get(block.id);
      if (reference && sameReference(block.own_ref, reference)) assignments.delete(block.id);
    }
    if (assignments.size) throw new ApiError("invalid_response", "own_ref");
    return updated;
  },
  /** Replaces the chapters and optionally the name; empty text without files clears the project. */
  replaceText: (pid: string, body: { text: string; split?: "paragraphs" | "lines" | "blank" | "markers"; name?: string; files?: { name: string; text: string }[] }) => postCoded<SpeechProject>(`/projects/${pid}/text`, body),
  /** Voices again only the words of the char range `from..to` of a block and puts them in place of those of its take.
   * The text and active take the range was measured on go with it: a block changed while the job waited is refused. */
  fragmentVoice: (pid: string, bid: string, body: { from: number; to: number; text: string; expect_text: string; expect_take: number | null } & ({ keep_timing: true; expect_file: string; expect_ref_file: string; expect_key: string; expect_cut: [number, number] | null } | { keep_timing?: never })) => postCoded<{ job_id: string }>(`/projects/${pid}/blocks/${bid}/fragment`, body),
  remove: (pid: string) => sendCoded<{ deleted: string }>("DELETE", `/projects/${pid}`),
  /** Takes back from the recycle bin the project deleted last under this id. */
  restore: (pid: string) => postCoded<{ restored: string }>(`/projects/${pid}/restore`, {}),
  synth: (pid: string, scope: { ids?: string[]; from?: string; force?: boolean; seed?: number }) => postCoded<{ job_id: string; queued?: number }>(`/projects/${pid}/synth`, scope),
  queue: (pid: string) => getCodedPolled<{ queue: QueuedSynth[] }>(`/projects/${pid}/queue`),
  unqueue: (pid: string, n?: number) => sendCoded<{ removed: number }>("DELETE", n == null ? `/projects/${pid}/queue` : `/projects/${pid}/queue/${n}`),
  history: (pid?: string) => getCoded<{ takes: HistoryTake[] }>(pid ? `/history?pid=${pid}` : "/history"),
  lint: (pid: string) => getCoded<{ issues: LintIssue[] }>(`/projects/${pid}/lint`),
  autoCast: (pid: string) => getCoded<{ picks: { speaker: string; voice: string | null }[] }>(`/projects/${pid}/auto-cast`),
  exportCheck: (pid: string, target?: string | ExportScope) => getCoded<ExportCheck>(
    `/projects/${pid}/export-check${target === undefined ? "" : typeof target === "string"
      ? `?chapter=${encodeURIComponent(target)}` : `?scope=${encodeURIComponent(JSON.stringify(target))}`}`,
  ),
  /** Mends the block's failed take where it went wrong, or voices the block again whole. */
  fix: (pid: string, bid: string) => postCoded<{ job_id: string }>(`/projects/${pid}/blocks/${bid}/fix`, {}),
  /** A take of the block by each side's engine and voice, the active take kept; the job's result names the takes. */
  ab: (pid: string, bid: string, sides: Omit<AbSide, "take">[]) => postCoded<{ job_id: string }>(`/projects/${pid}/blocks/${bid}/ab`, { sides: sides.map(({ engine, voice, model_profile }) => ({ engine, voice: voice || undefined, model_profile })) }),
  quality: (pid: string) => getCoded<QualityReport>(`/projects/${pid}/quality`),
  /** Recognition checks the ready takes now: `ids`, or every one whose words were not checked. */
  check: (pid: string, ids?: string[]) => postCoded<{ job_id: string }>(`/projects/${pid}/check`, ids ? { ids } : {}),
  timeline: (pid: string) => getCoded<{ blocks: TimelineBlock[] }>(`/projects/${pid}/timeline`),
  export: (pid: string, format: ExportFormat | "epub", target?: string | ExportScope, perBlock = false, partMinutes = 0, allowDuration = false, quality: ExportQuality = {}, perChapter = false, stems = false, allowUnvoiced = false,
    options: { template?: string; subfolder?: string; retry?: ExportRetry } = {}) => {
    const chapter = typeof target === "string" ? target : undefined;
    const scope = typeof target === "object" ? target : undefined;
    if (format === "epub" && (scope || options.retry || options.template || options.subfolder)) throw new ApiError("bad_request", "epub");
    const body = format === "epub"
      ? { format, ...(chapter !== undefined ? { chapter } : {}), ...(allowDuration ? { allow_duration: true } : {}) }
      : { format, chapter, scope, per_block: perBlock, part_minutes: partMinutes || undefined, per_chapter: perChapter || undefined, stems: stems || undefined, allow_duration: allowDuration || undefined, allow_unvoiced: allowUnvoiced || undefined, ...quality, ...options };
    return postCoded<{ job_id: string }>(`/projects/${pid}/export`, body);
  },
  exportsToFolder: async (pid: string, files: string[], folder?: string) => {
    const result = await postCoded<{ folder: string | null; copied?: number }>(
      `/projects/${pid}/exports-to-folder`, folder ? { files, folder } : { files });
    // The native picker returns null on cancellation; the editor uses an empty path for no selection.
    if (result.folder === null) return { ...result, folder: "" };
    if (typeof result.folder !== "string" || !result.folder.trim()) throw new ApiError("invalid_response", "folder");
    return { ...result, folder: result.folder };
  },
  fromSubtitles: (file: File, name?: string) => {
    const form = new FormData();
    if (name) form.append("name", name);
    form.append("file", file, file.name);
    return fetch(`${BASE}/projects/from-subtitles`, { method: "POST", body: form }).then(coded<{ project_id: string; project: SpeechProject }>);
  },
  /** Sound files onto a track (or a new one called `name`), one after another from `at` or after its last clip. */
  tracksUpload: (pid: string, files: File[], track: string | null, name: string, at: number | null) => {
    const form = new FormData();
    for (const f of files) form.append("file", f, f.name);
    if (track) form.append("track", track);
    if (name) form.append("name", name);
    if (at != null) form.append("at", String(at));
    return fetch(`${BASE}/projects/${pid}/tracks/upload`, { method: "POST", body: form }).then(coded<SpeechProject>);
  },
  musicStudios: () => getCoded<{ studios: MusicStudio[] }>("/music/studios"),
  trackMusic: (pid: string, body: { studio: string; values: Record<string, unknown>; track?: string | null; name?: string; at?: number | null }) => postCoded<{ job_id: string }>(`/projects/${pid}/tracks/music`, body),
  mediaUrl: (pid: string, file: string) => `${BASE}/projects/${pid}/media/${encodeURIComponent(file)}`,
  mediaPeaks: (pid: string, file: string) => getCoded<{ secs: number; per_second: number; peaks: number[] }>(`/projects/${pid}/media/${encodeURIComponent(file)}/peaks`),
  setOwnRef: (pid: string, block: string, file: File, whole: boolean, keep: boolean) => {
    const form = new FormData();
    form.append("file", file, file.name);
    if (whole) form.append("whole", "1");
    if (keep) form.append("keep", "1");
    return apiFetch(`${BASE}/projects/${pid}/blocks/${block}/ref`, { method: "POST", body: form }).then(coded<SpeechProject>);
  },
  bookPreview: (file: File, request = newBookRequest(), uploaded?: () => void) => {
    const form = new FormData();
    form.append("file", file, file.name);
    const { signal } = request.controller;
    const xhr = new XMLHttpRequest();
    const abort = () => xhr.abort();
    return new Promise<Response>((resolve, reject) => {
      signal.throwIfAborted();
      xhr.open("POST", `${BASE}/books/preview`);
      xhr.setRequestHeader("x-speech-window", WINDOW_ID);
      xhr.setRequestHeader("x-book-import-id", request.id);
      xhr.upload.onload = () => uploaded?.();
      xhr.onload = () => {
        try {
          resolve(new Response(xhr.responseText, { status: xhr.status }));
        } catch (error) { reject(error); }
      };
      xhr.onerror = xhr.ontimeout = () => reject(new ApiError("network", ""));
      xhr.onabort = () => reject(signal.reason);
      signal.addEventListener("abort", abort, { once: true });
      xhr.send(form);
    }).finally(() => signal.removeEventListener("abort", abort)).then(coded<BookPreview>);
  },
  bookChapter: (id: string, index: number, signal?: AbortSignal) =>
    apiFetch(`${BASE}/books/${id}/chapters/${index}`, { signal }).then(coded<{ title: string; text: string; removals?: BookRemoval[] }>),
  fromBook: (body: { id: string; name?: string; voice: string | null; chapters: { index: number; title?: string; text?: string }[]; names?: string[]; dialogue?: boolean; into?: string; dry_run?: boolean; block_chars?: number }, request = newBookRequest()) =>
    apiFetch(`${BASE}/projects/from-book`, {
      method: "POST", signal: request.controller.signal,
      headers: { "Content-Type": "application/json", "x-book-import-id": request.id },
      body: JSON.stringify({ ...body, summary_only: true }),
    }).then(coded<{ project_id: string; project?: SpeechProject; stats?: RebuildStats; backup?: string }>),
  cancelBookImport: async (id: string) => {
    const response = await apiFetch(`${BASE}/books/imports/${encodeURIComponent(id)}/cancel`, {
      method: "POST", signal: AbortSignal.timeout(10_000),
    });
    const result = await coded<{ cancelled: boolean }>(response);
    if (response.status !== 200 || result?.cancelled !== true) throw new ApiError("invalid_response", "cancelled");
  },
  renders: () => getCoded<{ renders: Render[] }>("/renders"),
  exports: (pid: string) => getCoded<{ files: { file: string; bytes: number; mtime: number }[]; dir: string }>(`/projects/${pid}/exports`),
  revealExport: (pid: string, file: string) => postCoded<{ ok: boolean }>(`/projects/${pid}/exports/${encodeURIComponent(file)}/reveal`, {}),
  saveExportAs: (pid: string, file: string) => postCoded<{ path: string | null; bytes?: number }>(`/projects/${pid}/exports/${encodeURIComponent(file)}/save-as`, {}),
  pack: (pid: string, audio: boolean, revision: number) => sendCoded<{ file: string; bytes: number }>(
    "POST", `/projects/${pid}/package`, { audio }, { "x-project-rev": String(revision) }),
  importPackage: (file: File) => {
    const form = new FormData();
    form.append("file", file, file.name);
    return fetch(`${BASE}/speechproj/import`, { method: "POST", body: form }).then(coded<{ project_id: string; voices_added: string[] }>);
  },
  engines: () => getCoded<{ engines: EngineCaps[] }>("/engines"),
  stress: (text: string, lang: string) => postCoded<StressResult>("/text/stress", { text, lang }),
  spellNumerals: (body: { locale: string; blocks: { text: string; lang: string; engine: string }[] }) =>
    postCoded<{ blocks: (string | null)[] }>("/text/spell-numerals", body),
  directSpeech: (text: string) => postCoded<{ parts: { speech: boolean; text: string }[]; speaker: string }>("/text/direct-speech", { text }),
  prepare: (text: string, pid?: string, block?: string, engine?: string) => postCoded<{ prepared: Prepared; stress_applied: boolean; stress_missing: boolean }>("/text/prepare", { text, pid, block, engine }),
  dictionary: () => getCoded<{ entries: DictEntry[] }>("/dictionary"),
  projectDictionary: (pid: string) => getCoded<{ entries: DictEntry[] }>(`/projects/${pid}/dictionary`),
  saveProjectDictionary: (pid: string, entries: DictEntry[], base?: number) => putDictionary(pid, entries, base),
  saveDictionary: (entries: DictEntry[], base?: string) => putDictionary(null, entries, base),
  importDictionary: (file: File) => {
    const form = new FormData();
    form.append("file", file, file.name);
    return fetch(`${BASE}/dictionary/import`, { method: "POST", body: form }).then(coded<{ entries: DictEntry[]; source: string }>);
  },
  dictionaryCounts: (pid: string) => getCoded<{ counts: Record<string, number> }>(`/projects/${pid}/dictionary-counts`),
  unknownWords: (pid: string) => getCoded<{ words: UnknownWord[]; stress_checked: boolean }>(`/projects/${pid}/unknown-words`),
  tryRule: (pid: string, body: { phrase: string; rule: DictEntry; voice: string | null }) => postCoded<{ job_id: string }>(`/projects/${pid}/dictionary/try`, body),
  tryUrl: (pid: string, file: string) => `${BASE}/projects/${pid}/tries/${encodeURIComponent(file)}`,
  /** A take as it sounds in the project: with its voice effect, with the clip's gain and fades over the kept part, and
   * with `level` (the project's loudness preset) as loud as its exported file will be. Without them — the model's file. */
  takeUrl: (pid: string, file: string, fx?: string | null, mix?: Mix, cut?: [number, number] | null, level?: string) => {
    const q = new URLSearchParams();
    if (fx) q.set("fx", fx);
    const mixed = !!mix && !isFlat(mix);
    if (mixed) {
      q.set("gain", String(mix.gain_db)); q.set("fin", String(mix.fade_in)); q.set("fout", String(mix.fade_out));
    }
    if (level && level !== "off") q.set("level", level);
    if (cut && (mixed || q.has("level"))) { q.set("a", String(cut[0])); q.set("z", String(cut[1])); }
    const query = q.toString();
    return `${BASE}/projects/${pid}/takes/${encodeURIComponent(file)}${query ? `?${query}` : ""}`;
  },
  takePeaks: (pid: string, file: string) => getCoded<{ secs: number; per_second: number; peaks: number[] }>(`/projects/${pid}/takes/${encodeURIComponent(file)}/peaks`),
  exportUrl: (pid: string, file: string) => `${BASE}/projects/${pid}/exports/${encodeURIComponent(file)}`,
};

export const activeTake = (b: Block): Take | null => (b.active == null ? null : b.takes.find((t) => t.n === b.active) ?? null);

export function sameRecording(a: Take | null | undefined, b: Take | null | undefined): boolean {
  return !!a && !!b && a.n === b.n && !!a.file?.trim() && a.file === b.file && a.key === b.key && a.created === b.created;
}

export function reviewableTake(block: Block): Take | null {
  if (block.pinned != null && block.pinned !== block.active) return null;
  const matches = block.takes.filter(take => take.n === block.active);
  return matches.length === 1 && matches[0].file?.trim() ? matches[0] : null;
}

export const newId = () => crypto.randomUUID().replace(/-/g, "").slice(0, 10);

// readable on both themes: each hue is mixed with the theme's text colour
export const SPEAKER_TINTS = ["color-mix(in oklab, var(--role-chart-1, #4cc2ff) 60%, var(--color-text))", "color-mix(in oklab, var(--role-chart-2, #f7a8c8) 60%, var(--color-text))", "color-mix(in oklab, var(--role-chart-3, #7ee0c3) 60%, var(--color-text))", "color-mix(in oklab, var(--role-chart-4, #ffc46b) 60%, var(--color-text))", "color-mix(in oklab, var(--role-chart-5, #b8a4ff) 60%, var(--color-text))", "color-mix(in oklab, #ff8b6b 60%, var(--color-text))", "color-mix(in oklab, #a5b8ff 60%, var(--color-text))", "color-mix(in oklab, #9be36e 60%, var(--color-text))"];

export const stressDoubts = (words: StressWord[]) =>
  words.filter(w => w.source !== "manual" && w.source !== "custom" &&
    (w.doubt || (w.variants && w.variants.length > 1) || w.yo_choice))
    .sort((a, b) => Number(b.doubt) - Number(a.doubt) || a.start - b.start);

export function manualStressChoices(word: string): string[] {
  const plain = word.replaceAll("+", "");
  return [word, ...Array.from(plain.matchAll(/[аеёиоуыэюя]/giu), match =>
    plain.slice(0, match.index) + "+" + plain.slice(match.index)
  ).filter(choice => choice !== word)];
}

/** `variant` (lower case, maybe with `+`) in the letter case of `word`. */
export function withCase(word: string, variant: string): string {
  const letters = Array.from(word).filter((c) => c !== "+");
  let i = 0;
  return Array.from(variant).map((c) => {
    if (c === "+") return c;
    const src = letters[i++];
    return src && src !== src.toLowerCase() ? c.toUpperCase() : c;
  }).join("");
}

/** Replace the characters `start..end` of `text` (counted in code points, as the server counts them). */
export function spliceChars(text: string, start: number, end: number, insert: string): string {
  const chars = Array.from(text);
  return [...chars.slice(0, start), ...Array.from(insert), ...chars.slice(end)].join("");
}

/** The place of the UTF-16 offset `at` as a code point index: the server counts a char range in code points, a textarea
 * selection in UTF-16 units. */
export function charOffset(text: string, at: number): number {
  return Array.from(text.slice(0, at)).length;
}

/** The UTF-16 range `from..to` of a textarea selection over `value` as UTF-16 offsets in `source`: a textarea normalises
 * CRLF and CR to LF, so a block's Windows line endings shift its offsets. */
export function sourceOffsets(source: string, value: string, from: number, to: number): [number, number] {
  const starts: number[] = [];
  let at = 0;
  for (let i = 0; i < source.length; ) {
    if (source[i] === "\r") {
      starts.push(at);
      if (source[i + 1] === "\n") {
        at += 2;
        i += 2;
      } else {
        at += 1;
        i += 1;
      }
      continue;
    }
    const size = (source.codePointAt(i) ?? 0) > 0xffff ? 2 : 1;
    starts.push(at);
    at += size;
    i += size;
  }
  const index = (utf16: number) => Array.from(value.slice(0, Math.max(0, Math.min(utf16, value.length)))).length;
  const offset = (i: number) => (i < starts.length ? starts[i] : source.length);
  // A split pair counts as one in the prefix, rounding the end up. Round only a nonempty selection's start down.
  const splitStart = from < to && from > 0 && value.codePointAt(from - 1)! > 0xffff;
  return [offset(index(splitStart ? from - 1 : from)), offset(index(to))];
}

export const newEntry = (find = "", say = ""): DictEntry => ({
  id: newId(), enabled: true, kind: "word", find, say, case_sensitive: false, whole_word: true, lang: "", voice: "", engine: "", note: "", source: "manual",
});

/** Seconds as m:ss.s (or h:mm:ss.s) for cue times. */
export function cueTime(t: number): string {
  const h = Math.floor(t / 3600);
  const m = Math.floor((t % 3600) / 60);
  const sec = (t % 60).toFixed(1).padStart(4, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
}
