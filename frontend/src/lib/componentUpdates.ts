import { api, ApiError, postCoded, type QueueJob, type SetupStatus } from "./api";

export type Candidate = { revision: number; digest: string; updated_at: string; overrides_count: number };
export const checks = ["idle", "repaired", "offline", "current", "available", "unavailable", "rejected", "conflict", "stale"] as const;
const kinds = ["engine", "model", "data", "runtime", "tool"] as const;
const actions = ["install", "update", "select", "hold", "unhold", "repair", "rollback"] as const;
export type Action = typeof actions[number];
type Target = { unitId: string; releaseId: string; variant: string };
export type Release = Target & {
  kind: typeof kinds[number]; family: string; version: string; backend: string;
  label: Record<string, string>; digest: string;
  installedReleaseId: string | null; selectedReleaseId: string | null;
  runningReleaseId: string | null; previousReleaseId: string | null;
  held: boolean; busy: boolean; restartRequired: boolean; reason: string | null;
  downloadBytes: number; dependencies: Target[]; actions: Action[];
};

const nonempty = (s: unknown) => typeof s === "string" && !!s.trim();
export const validDigest = (s: unknown) => typeof s === "string" && /^[a-f0-9]{64}$/.test(s);
export function validCandidate(c: Candidate) {
  return Number.isSafeInteger(c.revision) && c.revision > 0 && validDigest(c.digest)
    && Number.isSafeInteger(c.overrides_count) && c.overrides_count >= 0
    && typeof c.updated_at === "string" && Number.isFinite(Date.parse(c.updated_at));
}

function target(row: Target) {
  return row && [row.unitId, row.releaseId, row.variant].every(nonempty);
}

export function packagesFor(status: SetupStatus, digest: string | undefined) {
  const groups = new Map<string, Release[]>();
  if (!("packages" in status)) return groups;
  if (!Array.isArray(status.packages)) return null;
  const seen = new Set<string>();
  for (const row of status.packages as Release[]) {
    if (!row || !nonempty(row.kind)) return null;
    if (!kinds.includes(row.kind)) continue;
    const key = JSON.stringify([row.unitId, row.releaseId, row.variant]);
    if (seen.has(key) || !target(row) || !validDigest(row.digest) || row.digest !== digest
      || ![row.family, row.version, row.backend, row.label?.en].every(nonempty)
      || !Object.values(row.label).every(nonempty)
      || ![row.installedReleaseId, row.selectedReleaseId, row.runningReleaseId, row.previousReleaseId, row.reason]
        .every(value => value === null || nonempty(value))
      || ![row.held, row.busy, row.restartRequired].every(value => typeof value === "boolean")
      || !Number.isSafeInteger(row.downloadBytes) || row.downloadBytes < 0
      || !Array.isArray(row.dependencies) || !row.dependencies.every(target)
      || !Array.isArray(row.actions) || !row.actions.every(a => actions.includes(a))) return null;
    seen.add(key);
    const rows = groups.get(row.unitId);
    if (rows) rows.push(row);
    else groups.set(row.unitId, [row]);
  }
  return groups;
}

// coded() retains {code,detail} responses as the raw body of an HTTP error.
export function updateCode(error: unknown): string {
  if (!(error instanceof ApiError)) return "unknown";
  if (!error.code.startsWith("http_")) return error.code;
  try {
    const body = JSON.parse(error.detail);
    return typeof body?.code === "string" ? body.code : error.code;
  } catch {
    return error.code;
  }
}

export type Operation = { row: Release; action: Action; local: boolean };
export function transfers(action: Action) {
  return action === "install" || action === "update" || action === "repair";
}

export async function submitPackage({ row, action, local }: Operation, offline: boolean, current: () => boolean) {
  const { unitId, releaseId, variant, digest } = row;
  const request = { unitId, releaseId, variant, digest, action, offline: local || offline };
  const path = local ? (await api.pickFolder()).dir : null;
  if (local && path === null) return null;
  if (!current()) throw new ApiError("selection_changed", "");
  if (local && !nonempty(path)) throw new ApiError("invalid_request", "");
  const reply = await postCoded<{ download?: QueueJob; status?: SetupStatus }>(
    local ? "/setup/import" : "/setup/download", local ? { path, package: request } : { package: request });
  if (reply.download && !reply.status && !local && nonempty(reply.download.id)
    && Number.isSafeInteger(reply.download.attempt) && reply.download.attempt > 0) return reply.download;
  if (reply.status && !reply.download && Array.isArray(reply.status.components) && "packages" in reply.status) return reply.status;
  throw new ApiError("invalid_response", "");
}
