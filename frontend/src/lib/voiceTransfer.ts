import { api, apiFetch, ApiError, BASE, coded, type Capabilities, type TransferReferenceRequest } from "./api";

export type SuggestionInput = {
  provider: "local" | "server" | "openrouter";
  text: string;
  operation: "punctuate" | { translate: { lang: string; duration_s: number } };
};

export type Approval = {
  token: string;
  recipient: { provider: SuggestionInput["provider"]; model: string; address?: string };
};

export async function transferProvider(signal: AbortSignal) {
  const { selection, llm_provider } = await coded<Capabilities>(await apiFetch(`${BASE}/engine/capabilities`, {
    signal, redirect: "error", cache: "no-store",
  }));
  signal.throwIfAborted();
  const provider = llm_provider ?? selection?.llm_provider;
  if (provider !== "local" && provider !== "server" && provider !== "openrouter") {
    throw new ApiError("invalid_profile", "");
  }
  return provider;
}

type SuggestionRequest =
  | { action: "prepare"; input: SuggestionInput }
  | { action: "confirm"; input: SuggestionInput; token: string }
  | { action: "cancel"; token: string };

export async function suggestion<T>(body: SuggestionRequest, signal: AbortSignal): Promise<T> {
  const response = await apiFetch(`${BASE}/voices/transfer/suggest`, {
    method: "POST", headers: { "Content-Type": "application/json" },
    signal, redirect: "error", cache: "no-store", body: JSON.stringify(body),
  });
  return coded<T>(response);
}

export async function comparisonClip(request: TransferReferenceRequest, signal: AbortSignal) {
  const reference = await api.voiceTransferReference(request);
  signal.throwIfAborted();
  if (!reference.reference_id?.trim() || !reference.generation?.trim() || reference.name !== request.name || reference.source !== request.source ||
      (request.draft !== undefined && reference.draft !== request.draft) ||
      reference.lang !== request.lang || reference.span?.start !== request.span.start ||
      reference.span.end !== request.span.end || !Array.isArray(reference.modes)) {
    throw new ApiError("invalid_response", "reference");
  }
  const audio = await api.voiceTransferAudio(reference.reference_id, "reference", signal);
  signal.throwIfAborted();
  return { reference, audio };
}
