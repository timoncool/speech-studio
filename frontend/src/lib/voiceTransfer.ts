import { api, ApiError, type TransferReferenceRequest } from "./api";

export async function comparisonClip(request: TransferReferenceRequest, signal: AbortSignal) {
  const reference = await api.voiceTransferReference(request);
  signal.throwIfAborted();
  if (!reference.reference_id?.trim() || reference.name !== request.name || reference.source !== request.source ||
      reference.lang !== request.lang || reference.span?.start !== request.span.start ||
      reference.span.end !== request.span.end || !Array.isArray(reference.modes)) {
    throw new ApiError("invalid_response", "reference");
  }
  const audio = await api.voiceTransferAudio(reference.reference_id, "reference", signal);
  signal.throwIfAborted();
  return { reference, audio };
}
