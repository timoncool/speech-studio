import { getCoded, sendCoded } from "./api";

export type BaselineRow = {
  block: string; order: number; take: number | null; take_file: string | null; audio_identity: string | null;
  audio_available: boolean; source: string; start: number | null; end: number | null; duration: number | null;
  cut: [number, number] | null; overlap_cut: number | null; mix: { gain_db: number; fade_in: number; fade_out: number };
  pause_ms: number | null; words: number | null; block_wpm: number | null; speech_wpm: number | null;
};
export type ChapterBaseline = {
  schema: number; chapter: string; name: string; title: string; created_at: number; render_version: number;
  settings_fingerprint: string; rows: BaselineRow[];
};
export type BaselineChangeKind = "added" | "removed" | "reordered" | "take" | "montage" | "duration" | "tempo" | "status";
export type RowChange = { block: string; kinds: BaselineChangeKind[]; start_delta: number | null; end_delta: number | null; baseline_audio_available: boolean };
export type ShiftRange = { first: string; last: string; count: number; start_delta: number; end_delta: number };
export type BaselineDiff = {
  chapter: string; revision: number; baseline: ChapterBaseline | null; current: BaselineRow[]; changes: RowChange[];
  shifts: ShiftRange[]; unavailable_audio: string[];
};

const route = (pid: string, chapter: string) => `/projects/${encodeURIComponent(pid)}/director-review/chapters/${encodeURIComponent(chapter)}/baseline`;

export const directorBaselineApi = {
  get: (pid: string, chapter: string) => getCoded<BaselineDiff>(route(pid, chapter)),
  put: (pid: string, chapter: string, body: { name: string; replace?: boolean; allow_missing?: boolean; expected_revision: number }) =>
    sendCoded<BaselineDiff>("PUT", route(pid, chapter), body),
};
