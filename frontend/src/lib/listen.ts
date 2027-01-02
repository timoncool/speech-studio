import { ApiError, apiFetch, BASE, coded, getCoded, getCodedPolled, postCoded, putListening, recognitionGeneration, snapshotRev } from "./api";
export { recognitionGeneration } from "./api";
import type { Analysis, Cue, Revision } from "./subtitleBounds";
import type { RangeRequest } from "./compareAsr";

export type HallucinationFlag = "wordless" | "numeric" | "bracketed" | "credit" | "subtitle_word" | "shouted" | "known_phrase";
export type ListenWord = { text: string; start: number; end: number; cut: boolean };
export type ListenLine = {
  timing?: "none" | "segment" | "word" | "token" | null;
  id: string; start: number; end: number; speaker: string; text: string; words: ListenWord[];
  approx: boolean; flag: HallucinationFlag | null; evidence: string | null; hidden: boolean;
};
export type ListenEngine = "" | "parakeet" | "nemotron" | "gigaam" | "whisper" | "tinyasr" | "openrouter" | "fal";
export type VadConfig = { threshold: number; hysteresis: number; min_speech_ms: number; min_silence_ms: number; pad_ms: number };
export type ListenTask = "asr" | "vad" | "align" | "diar";
export type ListenSelection = {
  route_id: string; targetId?: string; session?: import("./modelRoutes").Fields; request?: import("./modelRoutes").Fields;
};
export type ListenProfiles = Partial<Record<ListenTask, ListenSelection | null>>;
export type SampleRanges = {
  source_version: string; rate: number; frames: number;
  segments: { start_sample: number; end_sample: number }[];
};
type RouteRequest = Revision & { route_id: string };
export type VadPreview = RouteRequest & SampleRanges & { project_id: string };
type PairRequest = RouteRequest & { speaker: string; reference_voice: string };
export type PairScore = Omit<PairRequest, keyof Revision> & { score: number; threshold: number; calibration: string };

export type ListenSettings = {
  profiles?: ListenProfiles | null;
  engine: ListenEngine; cloud_model: string; lang: string; speakers: number; separate: boolean; filter: boolean; prompt: string;
  denoise: boolean; denoise_db: number; vad: VadConfig;
};
/** Noise suppression limits in dB (0 removes as much as the model can); 18 keeps speech natural. */
export const DENOISE_LEVELS = [6, 12, 18, 24, 0] as const;
export const VAD_DEFAULTS: VadConfig = { threshold: 0.5, hysteresis: 0.15, min_speech_ms: 250, min_silence_ms: 100, pad_ms: 30 };
export type ListenFix = { heard: string; say: string };
export type ListenMade = { by: string; at: number; lang: string; separated: boolean; hidden: number };
export type SpeakerMarkKind = "together" | "uncertain";
export type FullSpeakerMark = {
  generation: number; line_id: string; word_index: number; start: number; end: number;
  kind: SpeakerMarkKind; other_speaker?: string;
};
export type LegacySpeakerMark = {
  line_id: string; word_index: number; generation?: undefined; start?: undefined; end?: undefined;
  kind?: undefined; other_speaker?: undefined;
};
export type SpeakerMark = FullSpeakerMark | LegacySpeakerMark;
export type DialogueSpeakers = [string | null, string | null];
export type DialoguePair = {
  start: number; end: number; rate: 24000; speakers: DialogueSpeakers;
  tracks: { lane: 0 | 1; file: string; frames: number }[];
};
export type ListenProject = {
  dialogue_pair?: DialoguePair | null;
  key?: string;
  speaker_marks?: SpeakerMark[];
  recognition_generation?: number;
  kind: "listening"; version: number; name: string; created: number; source: string; origin: string; duration: number;
  settings: ListenSettings; speakers: Record<string, string>; lines: ListenLine[]; fixes: ListenFix[]; reference: string; made: ListenMade | null;
};
export type ListenCard = { pid: string; kind: "listening"; name: string; mtime: number; created: number; duration: number; lines: number; speakers: number; transcribed: boolean };
export type TranscriptFormat = "srt" | "vtt" | "ass" | "txt" | "json";
export const TRANSCRIPT_FORMATS: TranscriptFormat[] = ["srt", "vtt", "ass", "txt", "json"];
export type WordOp = { op: "same" | "inserted" | "deleted" | "substituted"; expected: string | null; heard: string | null };
export type ReferenceCheck = { words: number; wer: number; ops: WordOp[] };

/** One word of the transcript in reading order: which line, which word, and its place in the flat list. */
export type Token = { line: number; word: number; index: number; text: string; start: number; end: number; cut: boolean };

// The listening merge keeps its editable fields; marks are staged beside it until the matching PUT succeeds.
const stagedSpeakerMarks = new Map<string, { marks: SpeakerMark[]; version: number }>();
let speakerMarksVersion = 0;

export function stageSpeakerMarks(pid: string, marks?: SpeakerMark[]): void {
  stagedSpeakerMarks.set(pid.toLowerCase(), {
    marks: marks ? structuredClone(marks) : [],
    version: ++speakerMarksVersion,
  });
}

export function tokensOf(lines: ListenLine[]): Token[] {
  const out: Token[] = [];
  lines.forEach((l, li) => {
    if (l.hidden) return;
    const parts = transcriptParts(l);
    l.words.forEach((w, wi) => {
      if (parts[wi]?.aligned) out.push({ line: li, word: wi, index: out.length, text: w.text, start: w.start, end: w.end, cut: w.cut });
    });
  });
  return out;
}

/** The player lands a little before the time it is sent to, so a word counts as started this much early. */
const SEEK_SLACK = 0.03;

/** The word sounding at `t`: the last word started by then, while it still sounds or until the next one starts. */
export function activeToken(tokens: Token[], at: number): number {
  const t = at + SEEK_SLACK;
  let lo = 0;
  let hi = tokens.length - 1;
  let found = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (tokens[mid].start <= t) { found = mid; lo = mid + 1; } else hi = mid - 1;
  }
  if (found < 0) return -1;
  const next = tokens[found + 1];
  return t < tokens[found].end || (next && t < next.start && t - tokens[found].end < 0.6) ? found : -1;
}

export function clock(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
}

/** Who a recording's speaker is like by voice: a named speaker (profile) or a library voice, and whether it is the same person. */
export type SpeakerMatch = { speaker: string; name: string | null; best: { name: string; kind: "profile" | "voice"; score: number; same: boolean } | null };

export type BeatPreview = {
  operation: "beat_markers"; project_id: string; rev: number; start: number; end: number;
  rate: number; expires_at_ms: number; preview_id: string; tracks: [];
  markers: { time: number; downbeat: boolean }[];
  route_id: string; release_id: string; generation: string; model: string;
  requestedTargetId: string | null; plannedTargetId: string | null; revision: string | null;
  backend: string; requested_backend: string | null; actual_device: unknown; requested_device: unknown;
};

export function checkBeatPreview(result: BeatPreview, pid: string, rev: number, start: number, end: number,
  route: import("./modelRoutes").ModelRoute) {
  if (result?.project_id !== pid || result.rev !== rev) throw new Error("project_changed");
  if (result.operation !== "beat_markers" || !Array.isArray(result.tracks) || result.tracks.length
    || !Number.isSafeInteger(result.rate) || result.rate <= 0
    || typeof result.preview_id !== "string" || !/^[a-f0-9]{32}$/.test(result.preview_id)
    || result.start !== Math.round(start * result.rate) / result.rate
    || result.end !== Math.round(end * result.rate) / result.rate
    || !Number.isSafeInteger(result.expires_at_ms) || !Array.isArray(result.markers) || !result.markers.length
    || result.markers.some((m, i) => !Number.isFinite(m?.time) || typeof m.downbeat !== "boolean"
      || m.time < result.start || m.time >= result.end || (i > 0 && m.time <= result.markers[i - 1].time))
    || (["route_id", "release_id", "generation", "model", "requestedTargetId", "plannedTargetId", "revision",
      "backend", "requested_backend", "actual_device", "requested_device"] as const)
      .some(key => result[key] !== (route[key] ?? null))) throw new Error("invalid_preview");
  if (result.expires_at_ms <= Date.now()) throw new Error("expired");
  return result;
}

export const listenApi = {
  beats: (pid: string, model: string, rev: number, start: number, end: number) =>
    postCoded<{ job_id: string }>(`/listen/${pid}/process`, { operation: "beat_markers", model, rev, start, end }),
  upload: (file: File) => {
    const form = new FormData();
    form.append("file", file, file.name);
    return apiFetch(`${BASE}/listen/upload`, { method: "POST", body: form }).then(coded<{ pid: string; project: ListenProject }>);
  },
  /** With `live` the recording is recognised phrase by phrase while it records (recordLive), in `lang`. */
  recordStart: (device?: string, live = false, lang = "auto") => postCoded<{ pid: string }>("/listen/record/start", { device: device ?? "", live, lang }),
  recordLive: () => getCodedPolled<{ running: boolean; lines: { start: number; end: number; text: string }[]; partial: { start: number; text: string } | null; error: string | null }>("/listen/record/live"),
  recordStop: () => postCoded<{ pid: string; project: ListenProject }>("/listen/record/stop", {}),
  get: (pid: string) => getCoded<ListenProject>(`/listen/${pid}`),
  put: async (pid: string, project: ListenProject, base?: number) => {
    const key = pid.toLowerCase();
    const staged = stagedSpeakerMarks.get(key);
    const body = staged ? { ...project, speaker_marks: structuredClone(staged.marks) } : project;
    const saved = await putListening(pid, body, base);
    if (staged && stagedSpeakerMarks.get(key)?.version === staged.version) stagedSpeakerMarks.delete(key);
    return saved;
  },
  audioUrl: (pid: string, lane?: 0 | 1) => `${BASE}/listen/${pid}/audio${lane === undefined ? "" : "?lane=" + lane}`,
  aligned: (pid: string, reference: string) => postCoded<{ lines: ListenLine[] }>(`/listen/${pid}/aligned`, { reference }),
  cueBounds: (pid: string, { rev, recognition_generation }: Revision, cues: Cue[]) =>
    postCoded<Analysis>(`/listen/${pid}/aligned`, { mode: "cue_bounds", rev, recognition_generation, cues }),
  transcribe: (pid: string, operation?: RouteRequest & ({ operation: "vad_preview" } | (SampleRanges & { operation: "transcribe_ranges" }))) =>
    postCoded<{ job_id: string }>(`/listen/${pid}/transcribe`, operation ?? {}),
  rangePreview: (pid: string, { rev, recognition_generation, start, end, engine, lang }: RangeRequest) =>
    postCoded<{ job_id: string }>(`/listen/${pid}/transcribe`, { mode: "range_preview", rev, recognition_generation, start, end, engine, lang }),
  async checkRangeBase(pid: string, rev: number, project: ListenProject, conflictRev?: number) {
    // Decoding a second signed snapshot would supersede the editor's base even at the same revision.
    const response = await apiFetch(`${BASE}/listen/${pid}`, { cache: "no-store" });
    if (!response.ok) return coded<never>(response);
    const current: ListenProject = await response.json();
    if (conflictRev !== undefined) {
      return response.headers.get("x-project-rev") === String(conflictRev) ? current : null;
    }
    return response.headers.get("x-project-rev") === String(rev) && current.source === project.source
      && current.created === project.created && recognitionGeneration(current) === recognitionGeneration(project)
      ? null : current;
  },
  cut: (pid: string) => postCoded<{ job_id: string }>(`/listen/${pid}/cut`, {}),
  /** With `rules` (a broadcaster's, from subtitleRules) subtitles go onto screens by its rules; without, as recognised. */
  export: (pid: string, format: TranscriptFormat, speakers: boolean, times: boolean, rules = "", digits = false) => postCoded<{ file: string; text: string; too_fast: number | null; digits_unknown: number | null }>(`/listen/${pid}/export`, { format, speakers, times, rules: rules || undefined, digits: digits || undefined }),
  subtitleRules: () => getCoded<{ rules: SubtitleRules[] }>("/listen/subtitle-rules"),
  stats: (pid: string) => getCoded<SpeakerStats>(`/listen/${pid}/stats`),
  watchStatus: () => getCodedPolled<WatchStatus>("/listen/watch"),
  watchStart: (config: WatchConfig) => postCoded<WatchStatus>("/listen/watch", config),
  watchStop: () => postCoded<WatchStatus>("/listen/watch/stop", {}),
  check: (pid: string, reference: string) => postCoded<ReferenceCheck>(`/listen/${pid}/check`, { reference }),
  toSpeech: (pid: string) => postCoded<{ pid: string }>(`/listen/${pid}/to-speech`, {}),
  speakersMatch: <T extends PairRequest | undefined = undefined>(pid: string, pair?: T) =>
    postCoded<T extends PairRequest ? PairScore : { speakers: SpeakerMatch[]; threshold: number }>(`/listen/${pid}/speakers/match`, pair ?? {}),
  speakerRemember: (pid: string, speaker: string) => postCoded<{ name: string; recordings: number }>(`/listen/${pid}/speakers/remember`, { speaker }),
  voices: (pid: string, speaker?: string) => postCoded<{ made: { speaker: string; voice: string; seconds: number }[]; skipped: string[] }>(`/listen/${pid}/voices`, speaker ? { speaker } : {}),
};

/** Marks the words of tokens `a..b` for removal, or returns them when all of them are marked already. */
export function toggleCut(lines: ListenLine[], tokens: Token[], a: number, b: number): ListenLine[] {
  const picked = tokens.slice(Math.min(a, b), Math.max(a, b) + 1);
  if (!picked.length) return lines;
  const cut = !picked.every((t) => t.cut);
  const next = lines.slice();
  for (const index of new Set(picked.map(token => token.line))) {
    const line = lines[index];
    next[index] = rememberParts({ ...line, words: [...line.words] }, transcriptParts(line));
  }
  for (const t of picked) next[t.line].words[t.word] = { ...next[t.line].words[t.word], cut };
  return next;
}

export function restoreAll(lines: ListenLine[]): ListenLine[] {
  return lines.map(l => l.words.some(w => w.cut)
    ? rememberParts({ ...l, words: l.words.map(w => ({ ...w, cut: false })) }, transcriptParts(l))
    : l);
}

/** Seconds marked for removal. */
export function cutSeconds(lines: ListenLine[]): number {
  return lines.reduce((s, l) => s + l.words.filter((w) => w.cut).reduce((x, w) => x + Math.max(0, w.end - w.start), 0), 0);
}

const compactEnd = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ー、。，！？：；「」『』（）【】《》]$/u;
const compactStart = /^[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ー、。，！？：；「」『』（）【】《》]/u;

export function separator(left: string, right: string, spaced?: boolean): string {
  if (!left || !right || /^[\p{Pe}\p{Pf},.!?:;…%。，、！？：；]/u.test(right) || /[\p{Ps}\p{Pi}]$/u.test(left)) return "";
  const compactLeft = compactEnd.test(left);
  const compactRight = compactStart.test(right);
  if (compactLeft && compactRight) return "";
  if (spaced !== undefined) return spaced ? " " : "";
  if (/\p{Nd}[.,]$/u.test(left) && /^\p{Nd}/u.test(right)) return "";
  return compactLeft || compactRight ? "" : " ";
}

type TranscriptPart = { text: string; before: string; after: string; aligned: boolean };

// Identical serialized lines can come from opposite merge orders. Never share provenance by ID or value.
const sourceParts = new WeakMap<ListenWord[], { source: string; parts: TranscriptPart[] }>();

function rememberParts(line: ListenLine, parts: TranscriptPart[]): ListenLine {
  if (parts.length) sourceParts.set(line.words, { source: line.text, parts });
  return line;
}

const wordInterior = /[\p{L}\p{N}\p{M}]/u;
function insideWord(left: string, right: string): boolean {
  return !compactEnd.test(left) && !compactStart.test(right)
    && wordInterior.test(left) && wordInterior.test(right);
}

export function transcriptParts(line: ListenLine): TranscriptPart[] {
  const known = sourceParts.get(line.words);
  if (known?.source === line.text) return known.parts;
  const source = line.text.trim();
  const words = line.words.map(word => word.text.trim());
  // Adjacent timed fragments (Go + Go) can form a single lexical word.
  const complete = words.join("").replace(/\s/g, "") === source.replace(/\s/g, "");
  const starts: number[] = [];
  let offset = 0;
  const parts: TranscriptPart[] = [];
  for (const text of words) {
    if (!text) return [];
    let start = source.indexOf(text, offset);
    while (!complete && start >= 0 && (
      insideWord(source[start - 1] || "", text[0]) ||
      insideWord(text[text.length - 1], source[start + text.length] || "")
    )) start = source.indexOf(text, start + 1);
    if (start < 0) return [];
    starts.push(start);
    parts.push({ text, before: source.slice(offset, start), after: "", aligned: true });
    offset = start + text.length;
  }
  // Only positions shared by the leftmost and rightmost ordered alignments are forced.
  let limit = source.length;
  for (let i = parts.length - 1; !complete && i >= 0; i--) {
    const { text } = parts[i];
    let start = source.lastIndexOf(text, limit - text.length);
    while (start > starts[i] && (
      insideWord(source[start - 1] || "", text[0]) ||
      insideWord(text[text.length - 1], source[start + text.length] || "")
    )) start = source.lastIndexOf(text, start - 1);
    parts[i].aligned = start === starts[i];
    limit = start;
  }
  if (parts.length) parts[parts.length - 1].after = source.slice(offset);
  let previous = "";
  for (const part of parts) {
    if (!part.text) continue;
    if (!part.before.trim()) part.before = separator(previous, part.text, Boolean(part.before));
    previous = part.text;
  }
  return parts;
}

function joined(parts: ReturnType<typeof transcriptParts>): string {
  return parts.map(part => part.before + part.text + part.after).join("").trim();
}

function freshId(lines: ListenLine[], suffix: string): string {
  let n = lines.length;
  while (lines.some((l) => l.id === `l${n}${suffix}`)) n += 1;
  return `l${n}${suffix}`;
}

/** The line cut in two before word `at`; both halves keep the speaker and the times of their words. */
export function splitLine(lines: ListenLine[], line: number, at: number): ListenLine[] {
  const l = lines[line];
  if (!l || at <= 0 || at >= l.words.length) return lines;
  const head = l.words.slice(0, at);
  const tail = l.words.slice(at);
  const parts = transcriptParts(l);
  if (!parts.length) return lines;
  const first = { ...l, words: head, text: joined(parts.slice(0, at)), end: head[head.length - 1].end };
  const text = joined(parts.slice(at));
  // Each edit clones the project. Only the new line's opaque ID can retain an exceptional seam without changing text or words.
  const before = /^\s/u.test(parts[at].before) ? " " : "";
  const suffix = before === separator(first.text, text) ? "" : before ? "-space" : "-tight";
  const second = { ...l, id: freshId(lines, suffix), words: tail, text, start: tail[0].start };
  rememberParts(first, parts.slice(0, at));
  rememberParts(second, [{ ...parts[at], before: parts[at].before.trimStart() }, ...parts.slice(at + 1)]);
  return [...lines.slice(0, line), first, second, ...lines.slice(line + 1)];
}

/** The line joined with the next one (the speaker of the first stays). */
export function mergeNext(lines: ListenLine[], line: number): ListenLine[] {
  const a = lines[line];
  const b = lines[line + 1];
  if (!a || !b) return lines;
  const words = [...a.words, ...b.words];
  const leftParts = transcriptParts(a);
  const rightParts = transcriptParts(b);
  const left = joined(leftParts) || a.text.trim();
  const right = joined(rightParts) || b.text.trim();
  const seam = /^l\d+-(space|tight)$/.exec(b.id);
  const spaced = seam ? seam[1] === "space" : undefined;
  const gap = separator(left, right, spaced);
  const text = left + gap + right;
  const merged = { ...a, words, text, end: Math.max(a.end, b.end), approx: a.approx || b.approx, flag: null, evidence: null };
  if (leftParts.length + rightParts.length === words.length) {
    const parts = [...leftParts, ...rightParts];
    if (rightParts.length) {
      const first = rightParts[0];
      parts[leftParts.length] = { ...first, before: (leftParts.length ? "" : left) + gap + first.before };
    } else if (leftParts.length) {
      const last = leftParts[leftParts.length - 1];
      parts[leftParts.length - 1] = { ...last, after: last.after + gap + right };
    }
    rememberParts(merged, parts);
  }
  return [...lines.slice(0, line), merged, ...lines.slice(line + 2)];
}

/** New text of a line: with the same number of words their times stay, otherwise the words spread over the line by length. */
export function setLineText(line: ListenLine, text: string): ListenLine {
  const parts = text.split(/\s+/).filter(Boolean);
  if (parts.length === line.words.length) return { ...line, text: parts.join(" "), words: line.words.map((w, i) => ({ ...w, text: parts[i] })) };
  const weight = (w: string) => Math.max(1, [...w].filter((c) => /[\p{L}\p{N}]/u.test(c)).length);
  const total = parts.reduce((s, w) => s + weight(w), 0);
  let at = line.start;
  const words = parts.map((w) => {
    const len = total ? ((line.end - line.start) * weight(w)) / total : 0;
    const word = { text: w, start: at, end: at + len, cut: false };
    at += len;
    return word;
  });
  return { ...line, text: parts.join(" "), words, approx: true };
}

/** A key for a new speaker and its default name. */
export function newSpeaker(speakers: Record<string, string>, name: (n: number) => string): [string, string] {
  let n = 0;
  while (String(n) in speakers) n += 1;
  return [String(n), name(n + 1)];
}

// readable on both themes: each hue is mixed with the theme's text colour
export const SPEAKER_COLORS = ["color-mix(in oklab, var(--role-chart-1, #4cc2ff) 60%, var(--color-text))", "color-mix(in oklab, var(--role-chart-2, #ffc46b) 60%, var(--color-text))", "color-mix(in oklab, var(--role-chart-3, #7ee0c3) 60%, var(--color-text))", "color-mix(in oklab, var(--role-chart-4, #ff8fb1) 60%, var(--color-text))", "color-mix(in oklab, var(--role-chart-5, #b8a4ff) 60%, var(--color-text))", "color-mix(in oklab, #ff6b6b 60%, var(--color-text))", "color-mix(in oklab, #9be15d 60%, var(--color-text))", "color-mix(in oklab, #f0a6ff 60%, var(--color-text))"];
export const speakerColor = (key: string) => SPEAKER_COLORS[(Number.parseInt(key, 10) || 0) % SPEAKER_COLORS.length];

/** A broadcaster's subtitle rules: characters per line, lines per screen, fastest reading, shortest and longest showing. */
export type SubtitleRules = { name: string; max_line_len: number; max_lines: number; max_cps: number; min_display_ms: number; max_display_ms: number };
/** A folder recognised in the background: every recording in it written as `formats` into `out` (empty — the folder
 * itself), `keep` watching it for new files; the work survives a restart. */
export type WatchConfig = Start & { folder: string; out: string; formats: TranscriptFormat[]; keep: boolean; rules: string; digits: boolean };
export type WatchItem = { file: string; pid: string | null; state: "queued" | "working" | "done" | "error"; error: string | null; outputs: string[] };
export type WatchStatus = { config: WatchConfig; on: boolean; running: boolean; items: WatchItem[]; done: number; errors: number; queued: number };
/** Who speaks how much: per speaker talk seconds, share of all talk (%), lines, words, words a minute, longest stretch. */
export type SpeakerStats = { talk_seconds: number; duration: number; speakers: { speaker: string; name: string; seconds: number; share: number; lines: number; words: number; wpm: number; longest: number }[] };

/** What Listening opens: sound and video files. */
export const MEDIA = "audio/*,video/*,.mkv,.avi,.wma,.opus,.flac,.m4a";
/** The recogniser and language a new recording starts with. */
export type Start = Pick<ListenSettings, "engine" | "lang" | "profiles">;

/** A new recording takes the start's recogniser and language, unless it was made already. */
export async function prepare(pid: string, project: ListenProject, start: Start): Promise<void> {
  const matches = ({ settings, made }: ListenProject) => made || (settings.engine === start.engine && settings.lang === start.lang
    && JSON.stringify(settings.profiles ?? null) === JSON.stringify(start.profiles ?? null));
  if (matches(project)) return;
  const fresh = await listenApi.get(pid);
  if (matches(fresh)) return;
  const base = snapshotRev(fresh);
  if (base === undefined) throw new ApiError("invalid_revision", "x-project-rev");
  await listenApi.put(pid, { ...fresh, settings: { ...fresh.settings, engine: start.engine, lang: start.lang, profiles: start.profiles } }, base);
}
