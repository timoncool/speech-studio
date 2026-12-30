import { ApiError, BASE, postCoded } from "./api";
import type { WordOp } from "./speech";

export type ActingChannel = NonNullable<ReturnType<typeof import("./performance/transport").pairChannel>>;
export const metrics = ["active_per_s", "inner_fraction", "span_st", "final_st_per_s", "contrast_db", "focus_db"] as const;
const mismatches = ["cancelled", "same_take", "role", "reading", "state", "engine", "parameters", "seed",
  "context", "voice", "reference", "cohort", "budget", "segments", "control_slice", "attempt_slice"] as const;
type Both<T> = { control: T; attempt: T };
type Metric = { Ok: Both<number> } | { Err: Both<string | null> };
type Check = {
  qc: "passed" | "pending" | "failed" | "unavailable";
  listener: [] | null;
  segments: ["unknown_language" | { wer: number } | { cer: number } | { unavailable: string }];
};
export type Evidence = Both<string> & {
  preference: string | null;
  report: {
    authorizes_adoption: false;
    outcome: "excluded" | "listen" | "comparable";
    mismatches: typeof mismatches[number][];
    checks: Both<Check> | null;
    measurements: (Record<typeof metrics[number], Metric | null> & { cosine: { Ok: number } | { Err: string } }) | null;
  };
};

const invalidPair = () => new ApiError("invalid_response", "acting_pair");
const uuid = (id: unknown): id is string => typeof id === "string"
  && /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(id);

export function pairedClip(wav: unknown) {
  if (!(wav instanceof ArrayBuffer) || wav.byteLength <= 44 || wav.byteLength % 2) throw invalidPair();
  const header = new DataView(wav);
  if (header.getUint32(0) !== 0x52494646 || header.getUint32(4, true) !== wav.byteLength - 8
    || header.getUint32(8) !== 0x57415645 || header.getUint32(12) !== 0x666d7420
    || header.getUint32(16, true) !== 16 || header.getUint16(20, true) !== 1 || header.getUint16(22, true) !== 1
    || header.getUint32(24, true) !== 24000 || header.getUint32(28, true) !== 48000
    || header.getUint16(32, true) !== 2 || header.getUint16(34, true) !== 16
    || header.getUint32(36) !== 0x64617461 || header.getUint32(40, true) !== wav.byteLength - 44) throw invalidPair();
  const length = (wav.byteLength - 44) / 2;
  return { length, start: 0, end: length, anchor: 0, blob: new Blob([wav], { type: "audio/wav" }) };
}

export function pairOrder(request: string, sides: unknown): [string, string] {
  if (!uuid(request) || !Array.isArray(sides) || sides.length !== 2 || !sides.every(uuid) || sides[0] === sides[1])
    throw invalidPair();
  const [first, second] = [...sides].sort();
  return parseInt(request.slice(-1), 16) % 2 ? [second, first] : [first, second];
}

export function verifiedEvidence(value: unknown, ids: string[], preference: string | null, clear: boolean) {
  const data = value as Evidence;
  if (!data || Object.keys(data).length !== 4 || data.preference !== preference || data.control === data.attempt
    || !ids.includes(data.control) || !ids.includes(data.attempt)) throw invalidPair();
  const report = data.report;
  if (!report || report.authorizes_adoption !== false || "winner" in report
    || !["excluded", "listen", "comparable"].includes(report.outcome)
    || !Array.isArray(report.mismatches) || !report.mismatches.every(key => mismatches.includes(key))) throw invalidPair();
  const { outcome, measurements, checks } = report;
  if (report.mismatches.length) {
    if (outcome !== "excluded" || checks !== null || measurements !== null) throw invalidPair();
    return data;
  }
  if (!checks || !measurements) throw invalidPair();
  const missing = (reason: unknown) => typeof reason === "string" && ["invalid_input", "cancelled", "too_long",
    "silence", "clipped", "boundary", "aperiodic", "insufficient", "unverified", "incompatible", "lexical_tone", "excluded"].includes(reason);
  for (const check of [checks.control, checks.attempt]) {
    if (!check || !["passed", "failed", "pending", "unavailable"].includes(check.qc)
      || (clear ? !Array.isArray(check.listener) || check.listener.length !== 0 : check.listener !== null)
      || !Array.isArray(check.segments) || check.segments.length !== 1) throw invalidPair();
    const segment = check.segments[0];
    let exact = false;
    if (segment !== "unknown_language") {
      if (!segment || typeof segment !== "object" || Object.keys(segment).length !== 1) throw invalidPair();
      if ("unavailable" in segment) {
        if (!missing(segment.unavailable)) throw invalidPair();
      } else {
        const rate = "wer" in segment ? segment.wer : segment.cer;
        if (!Number.isFinite(rate) || rate < 0) throw invalidPair();
        exact = rate === 0;
      }
    }
    if ((outcome === "comparable" && (!exact || !clear || check.qc !== "passed"))
      || (check.qc === "failed" && outcome !== "excluded")) throw invalidPair();
  }
  for (const key of metrics) {
    const metric = measurements[key];
    if (key === "focus_db" && metric === null) continue;
    if (!metric || Object.keys(metric).length !== 1) throw invalidPair();
    if ("Ok" in metric) {
      if (!Number.isFinite(metric.Ok?.control) || !Number.isFinite(metric.Ok?.attempt)) throw invalidPair();
    } else if (!metric.Err || (outcome === "comparable" && key !== "final_st_per_s")
      || ![metric.Err.control, metric.Err.attempt].every(reason => reason === null || missing(reason))
      || (!metric.Err.control && !metric.Err.attempt)) throw invalidPair();
  }
  const cosine = measurements.cosine;
  if (!cosine || Object.keys(cosine).length !== 1 || ("Ok" in cosine ? !Number.isFinite(cosine.Ok) : !missing(cosine.Err)))
    throw invalidPair();
  return data;
}

type Comparison = { id: string | null; delta_pct: number | null; reason: string | null };
type Interval = [number, number];
type Pause = {
  inside?: Interval; between?: Interval; quiet: Interval | null;
  reason: string | null; suspected_inside_word: boolean;
};
type Neighbor = { id: string; take: number | null; speech_gap_samples: number | null; reason: string | null };
export type Observation = {
  kind: "observation"; fingerprint: string; sample_rate: number; start: number; end: number;
  reason?: string; previous: Neighbor | null; next: Neighbor | null;
  melody?: { reason: string } | { span_st: number; final_st_per_s: number | null };
  timing?: { reason: string } | { words: Interval[]; pauses: Pause[] };
};

export function safeGap(observation: Observation, pause: Pause) {
  const { between, quiet } = pause;
  const timing = observation.timing;
  return observation.reason === undefined && observation.sample_rate === 24000
    && Number.isSafeInteger(observation.start) && observation.start >= 0 && Number.isSafeInteger(observation.end)
    && typeof observation.fingerprint === "string" && !!observation.fingerprint.trim()
    && pause.suspected_inside_word === false && pause.reason === null && !pause.inside
    && Array.isArray(between) && Array.isArray(quiet) && between.length === 2 && quiet.length === 2
    && [...between, ...quiet].every(Number.isSafeInteger)
    && between[0] > 0 && between[0] <= quiet[0] && quiet[1] <= between[1]
    && between[1] < observation.end - observation.start && quiet[1] - quiet[0] >= observation.sample_rate * 0.08
    && !!timing && "words" in timing && Array.isArray(timing.words)
    && timing.words.some((word, i) => word[1] === between[0] && timing.words[i + 1]?.[0] === between[1]);
}

export function verifiedGap(reply: unknown, observation: Observation, index: number, length: number) {
  const result = reply as { original: "a" | "b"; removed_samples: number; pause_index: number;
    lead_in: number; observation: Observation };
  const timing = observation.timing;
  const pause = timing && "pauses" in timing && timing.pauses[index];
  if (!pause || !safeGap(observation, pause) || !pause.quiet || !result || result.pause_index !== index
    || result.observation?.fingerprint !== observation.fingerprint || !["a", "b"].includes(result.original)
    || result.removed_samples !== Math.floor((pause.quiet[1] - pause.quiet[0]) / 2)
    || !Number.isSafeInteger(result.lead_in) || result.lead_in < 0
    || length < result.lead_in + observation.end - observation.start) throw invalidPair();
  return result;
}

type ReviewBlock = {
  prosody?: Observation | { reason: "no_audio" };
  id: string; status: string; start: number | null; end: number | null;
  wpm: number | null; active_wpm: number | null; reason: string | null;
  comparisons: Record<"previous" | "next" | "approved", Comparison>;
};
export type DirectorReport = {
  snapshot: string; revision: number;
  blocks: ReviewBlock[];
  joins: { join_id: string; left: string; right: string; gap_samples: number | null; cut_previous: boolean; reason: string | null }[];
  signals: { id: string; kind: keyof ReviewBlock["comparisons"]; delta_pct: number }[];
  coverage: { selected: number; audible: number; measured: number; words: number; sample_rate: number; threshold_pct: number };
};

export function review(pid: string, scope: { chapter?: string; ids?: string[] }, threshold_pct: number) {
  return postCoded<DirectorReport>(`/projects/${pid}/director/review`, { ...scope, threshold_pct });
}

type Preview = { join_id: string; url: string | null; reason?: string };

export async function previews(pid: string, report: DirectorReport, offset: number) {
  const path = `/projects/${pid}/director/previews`;
  const join_ids = report.joins.slice(offset, offset + 16).map(join => join.join_id);
  const response = await postCoded<{ snapshot: string; previews: Preview[] }>(path, {
    snapshot: report.snapshot, join_ids,
  });
  if (response.snapshot !== report.snapshot) throw new ApiError("snapshot_changed", "");
  const urls = new Map<string, string | null>();
  for (const { join_id, url, reason } of response.previews) {
    if (!join_ids.includes(join_id) || urls.has(join_id) ||
        (url === null ? reason !== "no_audio" :
          typeof url !== "string" || !url.startsWith(path + "/") || !/^[a-zA-Z0-9_-]+$/.test(url.slice(path.length + 1)))) {
      throw new ApiError("invalid_response", "previews");
    }
    urls.set(join_id, url === null ? null : BASE + url);
  }
  if (urls.size !== join_ids.length) throw new ApiError("invalid_response", "join_ids");
  return urls;
}

type Target = { snapshot: string; block_id: string };
export type Pronunciation = {
  block_id: string; take: number; url: string; sample_rate: number; start: number; end: number;
  status: "listen" | "partial" | "checked";
  coverage: { complete: boolean; timed: number | null; heard: number | null };
  spoken: string | null; heard: string | null; diff: WordOp[] | null;
};
export type Against = { against: "current" | "approved" } | { against: "baseline"; baseline_id: string };
type Clip = { url: string; anchor: number; length: number; start: number; end: number };
export type BlindPair = {
  comparison_token: string; sample_rate: number; interval: [number, number]; lead_in: number; a: Clip; b: Clip;
};

export function expired(error: unknown) {
  return error instanceof ApiError && ["snapshot_changed", "baseline_changed", "project_changed", "http_409"].includes(error.code);
}

function previewUrl(pid: string, url: string) {
  const prefix = `/projects/${pid}/director/previews/`;
  if (!url.startsWith(prefix) || !/^[a-zA-Z0-9_-]+$/.test(url.slice(prefix.length))) {
    throw new ApiError("invalid_response", "preview");
  }
  return BASE + url;
}

export async function pronunciation(pid: string, body: Target & { take: number }) {
  const data = await postCoded<Pronunciation>(`/projects/${pid}/director/pronunciation`, body);
  if (data.block_id !== body.block_id || data.take !== body.take || !(data.sample_rate > 0 && data.end > data.start)
      || !["listen", "partial", "checked"].includes(data.status) || !data.coverage
      || (data.diff !== null && !Array.isArray(data.diff))) throw new ApiError("invalid_response", "pronunciation");
  return { ...data, url: previewUrl(pid, data.url) };
}

export function candidate(pid: string, body: Target & { voice?: string; rate?: number; check: boolean }) {
  return postCoded<{ job_id: string }>(`/projects/${pid}/director/candidates`, body);
}

export async function compare(pid: string, body: Target & Against & { candidate: number }) {
  const pair = await postCoded<BlindPair>(`/projects/${pid}/director/compare`, body);
  if (!pair.comparison_token.trim() || pair.a.url === pair.b.url || pair.interval[0] !== 0 ||
      !Number.isSafeInteger(pair.sample_rate) || pair.sample_rate <= 0 ||
      !Number.isSafeInteger(pair.lead_in) || pair.lead_in < 0 || !Number.isSafeInteger(pair.interval[1]) ||
      pair.interval[1] <= pair.lead_in) throw new ApiError("invalid_response", "compare");
  for (const clip of [pair.a, pair.b]) {
    if (!Number.isSafeInteger(clip.anchor) || clip.anchor < pair.lead_in ||
        !Number.isSafeInteger(clip.length) || clip.length <= clip.anchor || !(clip.end > clip.start)) {
      throw new ApiError("invalid_response", "anchor");
    }
    clip.url = previewUrl(pid, clip.url);
  }
  return pair;
}

export function decide(pid: string, comparison_token: string, choice: "a" | "b" | "tie") {
  return postCoded<{ changed: boolean; active: number | null }>(
    `/projects/${pid}/director/compare/decision`, { comparison_token, choice });
}
