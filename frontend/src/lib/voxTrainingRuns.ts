import { apiFetch, ApiError, BASE, coded, postCoded } from "./api";
import type { VoxDatasetRef, VoxStatus } from "./voxTraining";

export type Recipe = {
  epochs: number; rank: number; alpha: number; lr: number; seed: number; max_patches: number;
  activation_checkpointing: boolean; warm_start_adapter_id?: string;
};
export type Plan = VoxDatasetRef & Recipe & { profile_id: string; device_id: string };
export type Run = VoxDatasetRef & {
  run_id: string; job_id: string; attempt: number; profile_id: string; device_id: string;
  status: "queued" | "running" | "cancelling" | "cancelled" | "interrupted" | "failed" | "completed";
  recipe: Recipe; adapter_ids: string[]; can_warm_start: boolean; can_resume: false; reason?: string;
  metrics: Partial<Record<"epoch" | "epochs" | "row" | "rows" | "loss_diff" | "loss_stop" | "loss_total" |
    "eval_total" | "elapsed_ms" | "peak_ram_bytes" | "peak_vram_bytes", number>> & { peak_scope?: string };
};
export type Adapter = {
  adapter_id: string; run_id: string; profile_id: string; rank: number; alpha: number;
  kind: "epoch" | "best" | "last"; epoch?: number; can_warm_start: boolean; can_compare: boolean;
  can_render: boolean; can_scale: boolean; reason?: string;
};
const root = "/voices/voxcpm";
const runs = root + "/runs";
const path = (id: string) => runs + "/" + encodeURIComponent(id);
const get = async <T>(url: string, signal: AbortSignal) =>
  coded<T>(await apiFetch(BASE + url, { method: "GET", signal, cache: "no-store" }));

export const active = (run: Run) => ["queued", "running", "cancelling"].includes(run.status);
export const sameAttempt = (a: Run, b: Run) =>
  a.run_id === b.run_id && a.attempt === b.attempt && a.job_id === b.job_id;
export const sameSet = (a: VoxDatasetRef, b: VoxDatasetRef) => a.dataset_id === b.dataset_id && a.revision === b.revision;
export const devicesFor = (status: VoxStatus, id: string) => {
  const profile = status.profiles.find(p => p.profile_id === id);
  return status.devices.filter(d => profile?.ready && profile.can_train && profile.device_ids.includes(d.device_id)
    && d.available && (d.kind === "cpu" || d.kind === "cuda"));
};

export function compatible(run: Run, adapter: Adapter) {
  return run.run_id === adapter.run_id && run.adapter_ids.includes(adapter.adapter_id)
    && run.profile_id === adapter.profile_id && run.recipe.rank === adapter.rank && run.recipe.alpha === adapter.alpha;
}

function checked(run: Run, expected?: Run) {
  if (!run?.run_id || !/^[\w-]+$/.test(run.job_id) || !Number.isSafeInteger(run.attempt)
    || (!active(run) && !["cancelled", "interrupted", "failed", "completed"].includes(run.status))
    || !run.recipe || !run.metrics || !Array.isArray(run.adapter_ids)
    || (expected && (!sameAttempt(run, expected) || !sameSet(run, expected) || run.profile_id !== expected.profile_id
      || run.device_id !== expected.device_id || (!active(expected) && run.status !== expected.status)))) {
    throw new ApiError("invalid_response", "run");
  }
  return run;
}

export async function history(signal: AbortSignal) {
  const [list, versions] = await Promise.all([
    get<{ runs: Run[] }>(runs, signal),
    get<{ adapters: Adapter[]; reason?: string }>(root + "/adapters", signal),
  ]);
  if (!Array.isArray(list?.runs) || !Array.isArray(versions?.adapters)
    || new Set(versions.adapters.map(a => a.adapter_id)).size !== versions.adapters.length) {
    throw new ApiError("invalid_response", "history");
  }
  return { runs: list.runs.map(run => checked(run)), ...versions };
}

export async function readRun(run: Run, signal: AbortSignal) {
  return checked(await get<Run>(path(run.run_id), signal), run);
}

export async function start(plan: Plan, request_id: string) {
  const run = checked(await postCoded<Run>(runs, { request_id, ...plan }));
  if (!sameSet(run, plan) || run.profile_id !== plan.profile_id || run.device_id !== plan.device_id)
    throw new ApiError("invalid_response", "start");
  return run;
}

export async function cancel(run: Run, request_id: string) {
  return checked(await postCoded<Run>(path(run.run_id) + "/cancel", { request_id, attempt: run.attempt }), run);
}
