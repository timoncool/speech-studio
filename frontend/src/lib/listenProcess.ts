import { api, apiFetch, BASE, coded, isObsoleteSnapshot, postCoded, snapshotRev } from "./api";
import type { ListenProject } from "./listen";

export type Interval = { start: number; end: number };
export type Preview = Interval & {
  project_id: string; rev: number; preview_id: string; expires_at_ms: number; rate: number;
  tracks: { index: number; frames: number }[];
};

export function currentBase(project: ListenProject, rev: number) {
  return snapshotRev(project) === rev && !isObsoleteSnapshot(project);
}

function requireLive(result: Preview) {
  if (result.expires_at_ms <= Date.now()) throw new Error("expired");
}

export async function processSelection(pid: string, project: ListenProject, rev: number, range: Interval,
  signal: AbortSignal, onCancelError: (error: unknown) => void): Promise<Preview> {
  const { start, end } = range;
  if (!currentBase(project, rev)) throw new Error("project_changed");
  const { job_id } = await postCoded<{ job_id: string }>(`/listen/${pid}/process`, {
    operation: "isolate_speech", model: "roformer", rev, start, end,
  });
  const cancel = () => void api.cancelJob(job_id).catch(onCancelError);
  if (signal.aborted) cancel();
  signal.addEventListener("abort", cancel, { once: true });
  let result: Preview;
  try {
    result = await api.watchJob(job_id, () => {}, signal) as Preview;
  } finally {
    signal.removeEventListener("abort", cancel);
  }
  if (!currentBase(project, rev) || result?.project_id !== pid || result.rev !== rev) throw new Error("project_changed");
  const { rate, tracks } = result;
  const first = Math.round(start * rate);
  const last = Math.round(end * rate);
  if (!Number.isSafeInteger(rate) || rate <= 0 || last <= first ||
      Math.abs(result.start - first / rate) > 1e-9 || Math.abs(result.end - last / rate) > 1e-9 ||
      !Number.isFinite(result.start) || !Number.isFinite(result.end) ||
      typeof result.preview_id !== "string" || !/^[a-f0-9]{32}$/.test(result.preview_id) ||
      !Number.isSafeInteger(result.expires_at_ms) || !Array.isArray(tracks) || !tracks.length ||
      tracks.some((track, index) => track?.index !== index || track.frames !== last - first)) {
    throw new Error("invalid_preview");
  }
  requireLive(result);
  return result;
}

export async function previewAudio(result: Preview, index: number, signal: AbortSignal) {
  requireLive(result);
  const response = await apiFetch(`${BASE}/listen/${result.project_id}/process/${result.preview_id}/${index}`,
    { signal, cache: "no-store" });
  if (response.status === 409) throw new Error("project_changed");
  if (response.status === 410) throw new Error("expired");
  if (!response.ok) return coded<never>(response);
  const audio = await response.blob();
  requireLive(result);
  return audio;
}
