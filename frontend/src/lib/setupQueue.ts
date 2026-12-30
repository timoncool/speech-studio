import { ApiError, type QueueJob, type SetupStatus } from "./api";
export type { QueueAction, QueueJob } from "./api";

export function queueSupported(status: SetupStatus | null): boolean {
  return status?.queue !== undefined;
}

export function queueItems(status: SetupStatus | null): readonly QueueJob[] {
  if (!status?.queue) return [];
  const latest = new Map<string, number>();
  for (const job of status.queue.items) latest.set(job.id, Math.max(latest.get(job.id) ?? 0, job.attempt));
  return status.queue.items.filter(job => latest.get(job.id) === job.attempt);
}

export function validateQueue(status: SetupStatus): void {
  if (status.queue === undefined) return;
  const queue = status.queue;
  if (!queue || !Number.isSafeInteger(queue.revision) || queue.revision < 0 || !Array.isArray(queue.items)) {
    throw new ApiError("invalid_response", "queue");
  }
  if (status.active !== null && (typeof status.active !== "object" || Array.isArray(status.active))) {
    throw new ApiError("invalid_response", "active");
  }
  const seen = new Set<string>();
  for (const job of queue.items) {
    if (!job || typeof job.id !== "string" || !job.id || !Number.isSafeInteger(job.attempt) || job.attempt < 1 ||
        !["queued", "downloading", "completed", "paused", "interrupted", "failed", "cancelled"].includes(job.status) ||
        (job.status === "queued" ? !Number.isSafeInteger(job.position) || job.position! < 1 : job.position !== null) ||
        !Array.isArray(job.ids) || !job.ids.every(id => typeof id === "string") ||
        (job.requirement != null && typeof job.requirement !== "string") ||
        (job.errorCode != null && typeof job.errorCode !== "string") || (job.error != null && typeof job.error !== "string") ||
        !["", "waiting", "verify", "download", "extract"].includes(job.phase) ||
        ![job.downloaded, job.total, job.speedBps, job.waitingS, job.startedAt, job.updatedAt].every(Number.isFinite) ||
        !Array.isArray(job.parts) || !job.parts.every(part => part && typeof part.id === "string" && Number.isFinite(part.done) && Number.isFinite(part.total))) {
      throw new ApiError("invalid_response", "queue.items");
    }
    if (job.subscribers !== undefined || job.subscription !== undefined) {
      if (typeof job.subscribers !== "number" || !Number.isSafeInteger(job.subscribers)
        || job.subscribers < (job.subscription === "joined" ? 1 : 0)
        || !job.subscription || !["joined", "paused", "cancelled", "other"].includes(job.subscription)) {
        throw new ApiError("invalid_response", "queue.items.subscription");
      }
    }
    const key = JSON.stringify([job.id, job.attempt]);
    if (seen.has(key)) throw new ApiError("invalid_response", "queue.items");
    seen.add(key);
  }
  if (status.active) {
    const active = status.active as QueueJob;
    const match = queue.items.find(job => job.id === active.id && job.attempt === active.attempt);
    const canonical = (value: unknown) => JSON.stringify(value, (_, item: unknown) =>
      item && typeof item === "object" && !Array.isArray(item)
        ? Object.fromEntries(Object.entries(item).sort(([a], [b]) => a.localeCompare(b))) : item);
    if (!match || active.status === "queued" || canonical(match) !== canonical(active)) {
      throw new ApiError("invalid_response", "active");
    }
  }
}
