import { ApiError, BASE, postCoded } from "./api";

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
