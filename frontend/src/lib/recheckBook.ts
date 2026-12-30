import { ApiError } from "./api";
import { reviewableTake, type Block, type SpeechProject } from "./speech";

export function recheckIds(blocks: Block[], status: SpeechProject["status"]) {
  const ids = new Set<string>();
  for (const block of blocks) {
    const state = status?.[block.id];
    if (!block.id.trim() || block.hidden || !block.text.trim() || !state?.key?.trim()) continue;
    const take = reviewableTake(block);
    if (!take || take.key !== state.key || take.text !== block.text) continue;
    if (state.state === "ready" || (state.state === "failed" && take.qc)) ids.add(block.id);
  }
  return [...ids];
}

export function recheckResult(value: unknown, ids: string[]) {
  const requested = new Set(ids);
  if (!value || typeof value !== "object" || !("checked" in value) || !("failed" in value)
    || typeof value.checked !== "number" || !Number.isInteger(value.checked)
    || value.checked < 0 || value.checked > requested.size || !Array.isArray(value.failed)
    || value.failed.length > value.checked || new Set(value.failed).size !== value.failed.length
    || !value.failed.every(id => typeof id === "string" && requested.has(id))) {
    throw new ApiError("invalid_response", "check.result");
  }
  return { checked: value.checked, failed: value.failed.length };
}
