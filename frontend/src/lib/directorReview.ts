import { ApiError, BASE, postCoded } from "./api";
import type { WordOp } from "./speech";

type Comparison = { id: string | null; delta_pct: number | null; reason: string | null };
type ReviewBlock = {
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
