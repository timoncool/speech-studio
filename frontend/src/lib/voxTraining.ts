import { apiFetch, ApiError, BASE, coded } from "./api";
import type { VoxTrainingBatch } from "./voxTrainingClips";

export type VoxProfile = {
  profile_id: string; label: string; ready: boolean; reason?: string;
  component_ids: string[]; device_ids: string[];
  can_train: boolean; can_compare: boolean; can_render: boolean;
  can_warm_start: boolean; can_resume: false; can_scale: boolean;
};
export type VoxDevice = {
  device_id: string; label: string; kind: "cpu" | "cuda"; available: boolean;
  reason?: string; free_bytes?: number; total_bytes?: number;
};
export type VoxDatasetRef = { dataset_id: string; revision: number };
type Summary = VoxDatasetRef & { train_count: number; holdout_count: number };
export type VoxStatus = { profiles: VoxProfile[]; devices: VoxDevice[]; datasets: Summary[] };
export type ClipEdit = {
  clip_id: string; text: string; split: "train" | "holdout"; enabled: boolean; ref_clip_id?: string | null;
};
export type DatasetClip = ClipEdit & { frames: number; sample_rate: number; patches: number; warnings: string[] };
export type VoxDataset = Summary & { consent: boolean; clips: DatasetClip[] };

const root = BASE + "/voices/voxcpm";
const sets = root + "/datasets";
const path = (id: string) => sets + "/" + encodeURIComponent(id);
const positive = (n: number) => Number.isSafeInteger(n) && n > 0;
const validSummary = (s: Summary) => typeof s?.dataset_id === "string" && /^[\w-]+$/.test(s.dataset_id)
  && positive(s.revision) && positive(s.train_count) && Number.isSafeInteger(s.holdout_count) && s.holdout_count >= 0;

async function request(url: string, signal: AbortSignal, body?: FormData | string) {
  const response = await apiFetch(url, {
    method: body === undefined ? "GET" : "POST", signal, cache: "no-store", body,
    headers: typeof body === "string" ? { "Content-Type": "application/json" } : undefined,
  });
  if (response.ok) return response;
  if (response.status === 409) {
    const problem = await response.json();
    throw new ApiError(problem.error, problem.detail, { current_revision: problem.current_revision, status: 409 });
  }
  return coded<never>(response);
}

export async function voxStatus(signal: AbortSignal) {
  const result = await coded<VoxStatus>(await request(root + "/status", signal));
  if (!Array.isArray(result?.profiles) || !Array.isArray(result.devices) || !Array.isArray(result.datasets)
    || !result.datasets.every(validSummary)) throw new ApiError("invalid_response", "status");
  return result;
}

async function snapshot(response: Response, id?: string, revision?: number, submitted?: ClipEdit[], consent?: boolean) {
  const set = await coded<VoxDataset>(response);
  if (!validSummary(set) || (id && set.dataset_id !== id) || (revision && set.revision !== revision)
    || typeof set.consent !== "boolean" || (consent !== undefined && consent !== set.consent)
    || !Array.isArray(set.clips) || (submitted && submitted.length !== set.clips.length)
    || !set.clips.every((clip, index) => {
      const sent = submitted?.[index];
      return typeof clip?.clip_id === "string" && /^[\w-]+$/.test(clip.clip_id)
        && typeof clip.text === "string" && typeof clip.enabled === "boolean" && ["train", "holdout"].includes(clip.split)
        && positive(clip.frames) && positive(clip.sample_rate) && positive(clip.patches)
        && Array.isArray(clip.warnings) && clip.warnings.every(w => typeof w === "string")
        && (!sent || (sent.clip_id === clip.clip_id && sent.text === clip.text && sent.enabled === clip.enabled
          && sent.split === clip.split && (sent.ref_clip_id ?? null) === (clip.ref_clip_id ?? null)));
    }) || new Set(set.clips.map(c => c.clip_id)).size !== set.clips.length
    || set.clips.filter(c => c.enabled && c.split === "train").length !== set.train_count
    || set.clips.filter(c => c.enabled && c.split === "holdout").length !== set.holdout_count
  ) throw new ApiError("invalid_response", "dataset");
  return set;
}

export async function readDataset(id: string, signal: AbortSignal, revision?: number) {
  return snapshot(await request(path(id) + (revision ? "?revision=" + revision : ""), signal), id, revision);
}

export async function readClip(set: VoxDatasetRef, clip: string, signal: AbortSignal) {
  const response = await request(path(set.dataset_id) + "/clips/" + encodeURIComponent(clip) + "?revision=" + set.revision, signal);
  if (!/^audio\/(wav|x-wav|wave)(;|$)/i.test(response.headers.get("Content-Type") || "")) {
    throw new ApiError("invalid_wav", "");
  }
  const blob = await response.blob();
  if (!blob.size) throw new ApiError("invalid_wav", "");
  return blob;
}

export async function writeDataset(signal: AbortSignal, request_id: string, consent: boolean, clips: ClipEdit[],
  source: VoxTrainingBatch | VoxDataset) {
  const json = JSON.stringify({ request_id, consent, clips,
    ...("revision" in source && { expected_revision: source.revision }) });
  const bytes = new TextEncoder().encode(json).length;
  if (bytes > 1024 * 1024) throw new ApiError("too_large", "");
  if ("revision" in source) {
    return snapshot(await request(path(source.dataset_id), signal, json), source.dataset_id, source.revision + 1, clips, consent);
  }
  if (!consent || !source.consent || !clips.length || clips.length !== source.pairs.length) throw new ApiError("invalid_manifest", "");
  if (clips.length > 1024 || source.pairs.reduce((n, p) => n + p.file.size, bytes) > 128 * 1024 * 1024) {
    throw new ApiError("too_large", "");
  }
  const form = new FormData();
  form.append("manifest", json);
  source.pairs.forEach(({ file }, index) => {
    const id = clips[index].clip_id;
    form.append(id, new File([file], id + ".wav", { type: "audio/wav" }));
  });
  return snapshot(await request(sets, signal, form), undefined, 1, clips, true);
}
