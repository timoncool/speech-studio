import { api, apiFetch, BASE, coded, isObsoleteSnapshot, postCoded, snapshotRev } from "./api";
import type { DialoguePair, DialogueSpeakers, ListenProject } from "./listen";
import type { ProfileSelection } from "./modelRoutes";
import { validateRegions, type Region, type RegionResult } from "./regionEffect";

export type Interval = { start: number; end: number };
export type ProcessCopy = { project_id: string; export_file: string };
const processedFile = /^processed-[a-f0-9]{64}\.wav$/;

export async function copyProcess(pid: string, previewId: string, rev: number, signal?: AbortSignal): Promise<ProcessCopy> {
  if (!/^[a-zA-Z0-9]{1,40}$/.test(pid) || !/^[a-f0-9]{32}$/.test(previewId)
      || !Number.isSafeInteger(rev) || rev < 0) throw new Error("invalid_preview");
  const response = await apiFetch(`${BASE}/listen/${pid}/process/${previewId}/copy`, {
    method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ rev }), signal,
  });
  const copy = await coded<ProcessCopy>(response);
  if (typeof copy?.project_id !== "string" || copy.project_id === pid || !/^[a-zA-Z0-9]{1,40}$/.test(copy.project_id)
      || typeof copy.export_file !== "string" || !processedFile.test(copy.export_file)) throw new Error("invalid_preview");
  return copy;
}

export function publishedWav(pid: string, project: ListenProject) {
  if (project.source !== "source.wav" || !project.origin?.startsWith("listen-copy:v1:")) return;
  const [, , owner, source, rev, start, end, file, ...extra] = project.origin.split(":");
  if (owner === pid && source !== pid && /^[a-zA-Z0-9]{1,40}$/.test(source)
      && /^\d+$/.test(rev) && Number.isSafeInteger(Number(rev)) && start && Number(start) >= 0
      && Number.isFinite(Number(end)) && Number(end) > Number(start) && processedFile.test(file) && !extra.length) return file;
}
export const operationSlots = ["sidon", "overtone", "deformer", "beat"] as const;
export const instrumentIds = ["drums", "bass", "vocals", "piano", "acoustic_guitar", "electric_guitar",
  "wind", "pitched_percussion", "keys", "sitar", "sound_effects", "strings"] as const;
type InstrumentProfile = {
  selection: ProfileSelection & { targetId?: string };
  release_id: string; generation: string; plannedTargetId?: string; revision?: string;
};
export type OperationSlot = {
  operation: Exclude<typeof operationSlots[number], "deformer"> | "separate_dialogue" | "separate_instruments";
  model: string; profile?: InstrumentProfile;
};
export type DialogueOrder = [0, 1] | [1, 0];

export function validDialogue(pair: DialoguePair | null | undefined, duration: number): pair is DialoguePair {
  if (!pair || pair.rate !== 24000 || !Number.isFinite(pair.start) || !Number.isFinite(pair.end)
    || pair.start < 0 || pair.end <= pair.start || !(pair.end <= duration + 0.5 / pair.rate)
    || !Array.isArray(pair.speakers) || pair.speakers.length !== 2
    || !pair.speakers.every(key => key === null || (typeof key === "string" && key.trim()))
    || !Array.isArray(pair.tracks) || pair.tracks.length !== 2) return false;
  const frames = Math.round(pair.end * pair.rate) - Math.round(pair.start * pair.rate);
  return Number.isSafeInteger(frames) && frames > 0 && pair.tracks.every((track, lane) =>
    track?.lane === lane && track.frames === frames && typeof track.file === "string"
    && /^[\p{L}\p{N}_-][\p{L}\p{N} _.-]*\.wav$/iu.test(track.file)
    && !/^(con|prn|aux|nul|com[1-9]|lpt[1-9]) *\./i.test(track.file))
    && pair.tracks[0].file.toLowerCase() !== pair.tracks[1].file.toLowerCase();
}
export type Preview = Interval & {
  project_id: string; rev: number; preview_id: string; expires_at_ms: number; rate: number;
} & (
  | { tracks: { index: number; frames: number }[]; markers?: never; details?: RegionResult }
  | { tracks: []; markers: number[]; details?: never }
);

export function currentBase(project: ListenProject, rev: number) {
  return snapshotRev(project) === rev && !isObsoleteSnapshot(project);
}

function requireLive(result: Preview) {
  if (result.expires_at_ms <= Date.now()) throw new Error("expired");
}

async function processJob(pid: string, body: object, signal: AbortSignal, onCancelError: (error: unknown) => void) {
  const { job_id } = await postCoded<{ job_id: string }>(`/listen/${pid}/process`, body);
  if (!job_id || typeof job_id !== "string") throw new Error("invalid_preview");
  const cancel = () => void api.cancelJob(job_id).catch(onCancelError);
  if (signal.aborted) cancel();
  signal.addEventListener("abort", cancel, { once: true });
  try {
    signal.throwIfAborted();
    return await api.watchJob(job_id, () => {}, signal);
  } finally {
    signal.removeEventListener("abort", cancel);
  }
}

export async function keepRegion(project: ListenProject, preview: Preview, signal: AbortSignal, onCancelError: (error: unknown) => void) {
  const { project_id: pid, rev, preview_id } = preview;
  requireLive(preview);
  if (preview.markers || preview.tracks.length !== 1) throw new Error("invalid_preview");
  if (!preview.details || !currentBase(project, rev)) throw new Error("project_changed");
  const result = await processJob(pid, { operation: "region_keep", rev, preview_id }, signal, onCancelError) as { project_id: string };
  signal.throwIfAborted();
  if (!currentBase(project, rev)) throw new Error("project_changed");
  if (typeof result?.project_id !== "string" || !/^[a-z0-9]{1,40}$/i.test(result.project_id) ||
      result.project_id.toLowerCase() === pid.toLowerCase()) throw new Error("invalid_preview");
  return result.project_id;
}

export async function keepDialogue(project: ListenProject, preview: Preview, order: DialogueOrder,
  speakers: DialogueSpeakers, signal: AbortSignal, onCancelError: (error: unknown) => void) {
  const { project_id: pid, preview_id, rev, start, end, rate } = preview;
  requireLive(preview);
  if (!currentBase(project, rev)) throw new Error("project_changed");
  if (rate !== 24000 || preview.tracks.length !== 2 ||
    speakers.some(key => key !== null && !Object.hasOwn(project.speakers, key))) throw new Error("invalid_preview");
  const result = await processJob(pid, { operation: "dialogue_keep", preview_id, rev, order, speakers },
    signal, onCancelError) as Interval & { project_id: string; rate: number; speakers: DialogueSpeakers; dialogue_pair: DialoguePair };
  signal.throwIfAborted();
  if (!currentBase(project, rev)) throw new Error("project_changed");
  const pair = result?.dialogue_pair;
  if (!validDialogue(pair, project.duration) || typeof result.project_id !== "string"
    || !/^[a-z0-9]{1,40}$/i.test(result.project_id) || result.project_id.toLowerCase() === pid.toLowerCase()
    || [result, pair].some(item => item.start !== start || item.end !== end || item.rate !== rate
      || JSON.stringify(item.speakers) !== JSON.stringify(speakers))) throw new Error("invalid_preview");
  return result.project_id;
}

export async function processSelection(pid: string, project: ListenProject, rev: number, range: Interval,
  signal: AbortSignal, onCancelError: (error: unknown) => void, regions?: Region[], slot?: OperationSlot): Promise<Preview> {
  const { start, end } = range;
  if (!currentBase(project, rev)) throw new Error("project_changed");
  const profile = slot?.profile;
  if (slot && (regions || !slot.model.trim())) throw new Error("invalid_preview");
  if (slot?.operation === "separate_instruments") {
    const overlap = profile?.selection.request.audio_chunk_overlap_sec;
    if (!profile || profile.selection.route_id !== slot.model || !profile.release_id || !profile.generation
      || Object.keys(profile.selection.session).length || Object.keys(profile.selection.request).length !== 1
      || typeof overlap !== "number" || !Number.isFinite(overlap) || overlap < 0 || overlap > 3.9) throw new Error("invalid_preview");
  } else if (profile || (slot && slot.operation !== "separate_dialogue"
    && !operationSlots.some(slug => slug !== "deformer" && slug === slot.operation))) throw new Error("invalid_preview");
  const result = await processJob(pid, regions ? { operation: "region_preview", rev, start, end, regions } : {
    operation: slot ? slot.operation : "isolate_speech", model: slot ? slot.model : "roformer", rev, start, end,
    ...(profile && { profile }),
  }, signal, onCancelError) as Preview;
  signal.throwIfAborted();
  if (!currentBase(project, rev) || result?.project_id !== pid || result.rev !== rev) throw new Error("project_changed");
  const { rate, tracks } = result;
  const first = Math.round(start * rate);
  const last = Math.round(end * rate);
  if (!Number.isSafeInteger(rate) || rate <= 0 || last <= first ||
      Math.abs(result.start - first / rate) > 1e-9 || Math.abs(result.end - last / rate) > 1e-9 ||
      !Number.isFinite(result.start) || !Number.isFinite(result.end) ||
      typeof result.preview_id !== "string" || !/^[a-f0-9]{32}$/.test(result.preview_id) ||
      !Number.isSafeInteger(result.expires_at_ms) || !Array.isArray(tracks) || "details" in result ||
      !Number.isSafeInteger(last - first) ||
      tracks.some((track, index) => track?.index !== index || track.frames !== last - first)) {
    throw new Error("invalid_preview");
  }
  requireLive(result);
  if (!profile && "operation" in result && result.operation === "separate_instruments") throw new Error("invalid_preview");
  if (profile) {
    const receipt = result as Preview & Partial<InstrumentProfile> & {
      operation?: string; route_id?: string; requestedTargetId?: string; runningTargetId?: string;
    };
    if (receipt.operation !== "separate_instruments" || receipt.route_id !== profile.selection.route_id
      || receipt.release_id !== profile.release_id || receipt.generation !== profile.generation
      || (receipt.requestedTargetId ?? null) !== (profile.selection.targetId ?? null)
      || (receipt.plannedTargetId ?? null) !== (profile.plannedTargetId ?? null)
      || (receipt.runningTargetId ?? null) !== (profile.plannedTargetId ?? null)
      || (receipt.revision ?? null) !== (profile.revision ?? null)
      || "markers" in result || rate !== 44100 || tracks.length !== instrumentIds.length
      || tracks.some((track, index) => !("id" in track) || track.id !== instrumentIds[index])) throw new Error("invalid_preview");
  }
  if (slot?.operation === "separate_dialogue" && (rate !== 24000 || tracks.length !== 2 || "markers" in result)) {
    throw new Error("invalid_preview");
  }
  if ("markers" in result) {
    const markers = result.markers;
    if (!slot || tracks.length || !Array.isArray(markers) || !markers.length ||
        markers.some((frame, index) => !Number.isSafeInteger(frame) || frame < 0 || frame >= last - first ||
          (index > 0 && frame <= markers[index - 1]))) throw new Error("invalid_preview");
    return result;
  }
  if (!tracks.length) throw new Error("invalid_preview");
  if (regions) {
    if (tracks.length !== 1) throw new Error("invalid_preview");
    return { ...result, details: validateRegions(result as Preview & RegionResult, regions) };
  }
  return result;
}

export async function previewAudio(result: Preview, index: number, signal: AbortSignal) {
  requireLive(result);
  if (result.markers || !result.tracks.some(track => track.index === index)) throw new Error("invalid_preview");
  const response = await apiFetch(`${BASE}/listen/${result.project_id}/process/${result.preview_id}/${index}`,
    { signal, cache: "no-store" });
  if (response.status === 409) throw new Error("project_changed");
  if (response.status === 410) throw new Error("expired");
  if (!response.ok) return coded<never>(response);
  const audio = await response.blob();
  signal.throwIfAborted();
  requireLive(result);
  return audio;
}
