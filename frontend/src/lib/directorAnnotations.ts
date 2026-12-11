import { BASE, apiFetch, coded } from "./api";
import type { PaceChange } from "./directorReview";

export type TempoMarkKind = "slow_down" | "build" | "pause_before_climax" | "note";
export type TempoMarkInvalidReason = "boundary_missing" | "boundary_changed" | "reference_changed" | "join_required" | "join_changed";
export type DirectorIssueKind = "tempo" | "qc" | "join";
export type DirectorIssueRule = "tempo" | "qc" | "join_pace" | "join_pause_heuristic" | "join_pause_jev" | "join_overlap_heuristic" | "join_overlap_jev";
export type TempoMark = {
  id: string; chapter: string; start_block: string; end_block: string; kind: TempoMarkKind; comment: string;
  min_wpm: number | null; max_wpm: number | null; reference_block: string | null; reference_take: number | null;
  join_left: string | null; join_right: string | null; invalid_reason: TempoMarkInvalidReason | null;
};
export type DirectorIssueStatus = "open" | "needs_review" | "accepted" | "fix" | "closed";
export type DirectorIssue = {
  id: string; fingerprint: string; kind: DirectorIssueKind; rule: DirectorIssueRule; blocks: string[]; chapter: string; speaker: string;
  status: DirectorIssueStatus; remark: string; first_seen: number; last_seen: number;
  details: { source?: "heuristic" | "jev"; gap?: number; pace?: PaceChange; position?: { time?: number | null; start?: number | null; end?: number | null }; [key: string]: unknown };
  history: { status: string; fingerprint: string; remark: string; at: number }[];
};
export type DirectorAnnotationsPayload = { marks: TempoMark[]; issues: DirectorIssue[] };

const base = (pid: string) => `/projects/${encodeURIComponent(pid)}/director-review`;
async function send<T>(path: string, method: "PUT" | "DELETE", body?: unknown): Promise<T> {
  const response = await apiFetch(`${BASE}${path}`, {
    method,
    ...(body === undefined ? {} : { headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) }),
  });
  return coded<T>(response);
}

export const directorAnnotationsApi = {
  putMark: (pid: string, mark: TempoMark) => send<DirectorAnnotationsPayload>(`${base(pid)}/tempo-marks/${encodeURIComponent(mark.id)}`, "PUT", mark),
  deleteMark: (pid: string, id: string) => send<DirectorAnnotationsPayload>(`${base(pid)}/tempo-marks/${encodeURIComponent(id)}`, "DELETE"),
  decide: (pid: string, issue: DirectorIssue, status: "open" | "accepted" | "fix", remark: string) =>
    send<DirectorAnnotationsPayload>(`${base(pid)}/issues/${encodeURIComponent(issue.id)}`, "PUT", { status, remark, expected_fingerprint: issue.fingerprint }),
};
