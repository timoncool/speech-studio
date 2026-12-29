import { apiFetch, ApiError, BASE, coded } from "./api";
import type { Run } from "./voxTrainingRuns";
import { sameSet } from "./voxTrainingRuns";

export const sides = ["a", "b", "a2"] as const;
export type Side = typeof sides[number];
type Inputs = Pick<Run, "dataset_id" | "revision" | "device_id" | "profile_id"> & {
  adapter_id: string; seed: number; ref_clip_id?: string;
};
export type Trial = Inputs & {
  comparison_id: string; job_id: string; status: Run["status"]; reason?: string;
  available_sides: Side[];
  measurements: { duration_ms: number; frames: number; pcm_sha256: string; wav_sha256: string }[];
  base_pcm_equal?: boolean; diagnostic?: string;
};
export type Intent = (Inputs & { text: string }) | { repeat_of: string };
const root = BASE + "/voices/voxcpm/comparisons";
const path = (id: string) => root + "/" + encodeURIComponent(id);
const id = (value: string) => typeof value === "string" && /^[\w-]+$/.test(value);

function checked(row: Trial, expected?: Inputs) {
  if (!row || !id(row.comparison_id) || !id(row.job_id) || !row.adapter_id || !row.profile_id || !row.device_id
    || !id(row.dataset_id) || !Number.isSafeInteger(row.revision) || row.revision < 1
    || !Number.isSafeInteger(row.seed) || row.seed < 0 || (row.ref_clip_id !== undefined && !id(row.ref_clip_id))
    || !["queued","running","cancelling","cancelled","failed","completed","interrupted"].includes(row.status)
    || !Array.isArray(row.available_sides) || !Array.isArray(row.measurements)
    || row.measurements.length !== row.available_sides.length
    || new Set(row.available_sides).size !== row.available_sides.length
    || !row.available_sides.every(side => sides.includes(side))
    || !row.measurements.every(m => Number.isFinite(m?.duration_ms) && m.duration_ms > 0)
    || (expected && (!sameSet(row, expected) || row.adapter_id !== expected.adapter_id
      || row.profile_id !== expected.profile_id || row.device_id !== expected.device_id
      || row.seed !== expected.seed || row.ref_clip_id !== expected.ref_clip_id))) {
    throw new ApiError("invalid_response", "comparison");
  }
  return row;
}

export async function trials(signal: AbortSignal) {
  const list = await coded<{ comparisons: Trial[] }>(await apiFetch(root, { method: "GET", signal, cache: "no-store" }));
  if (!Array.isArray(list?.comparisons)) throw new ApiError("invalid_response", "comparisons");
  return list.comparisons.map(row => checked(row));
}

export async function snapshot(row: Trial, signal: AbortSignal) {
  const response = await apiFetch(path(row.comparison_id), { method: "GET", signal, cache: "no-store" });
  const next = checked(await coded<Trial>(response), row);
  if (next.comparison_id !== row.comparison_id || next.job_id !== row.job_id)
    throw new ApiError("invalid_response", "comparison_id");
  return next;
}

export async function submit(intent: Intent, request_id: string, signal: AbortSignal, previous?: Trial) {
  const response = await apiFetch(root, {
    method: "POST", headers: { "Content-Type": "application/json" }, signal,
    body: JSON.stringify({ request_id, ...intent }),
  });
  const next = checked(await coded<Trial>(response), "repeat_of" in intent ? previous : intent);
  if ("repeat_of" in intent && next.comparison_id === intent.repeat_of)
    throw new ApiError("invalid_response", "repeat_of");
  return next;
}

export async function recording(comparison: string, side: Side, signal: AbortSignal) {
  const url = path(comparison) + "/audio/" + encodeURIComponent(side);
  const response = await apiFetch(url, { method: "GET", signal, cache: "no-store" });
  if (!response.ok) return coded<never>(response);
  if (!/^audio\/(wav|x-wav|wave)(;|$)/i.test(response.headers.get("Content-Type") || ""))
    throw new ApiError("invalid_wav", "");
  const blob = await response.blob();
  if (!blob.size) throw new ApiError("invalid_wav", "");
  return blob;
}
