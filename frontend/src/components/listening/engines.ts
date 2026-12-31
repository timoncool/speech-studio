import { useEffect, useState } from "react";
import { api, ApiError, slot, type Capabilities, type EngineRoute } from "../../lib/api";
import type { ListenEngine, Start } from "../../lib/listen";
import { asrLanguageChoices } from "../../lib/asrLanguageChoices";
import { errorText } from "../../lib/voices";

export const tasks = ["asr", "vad", "align", "diar"] as const;

export function defaultAsrEngine(caps: Capabilities | undefined) {
  if (!caps) return "parakeet";
  if (slot(caps.selection, "or_asr_on") === "1") return "openrouter";
  const chosen = slot(caps.selection, "asr_engine");
  if (chosen) return chosen;
  const legacy = slot(caps.selection, "asr");
  if (legacy) {
    // Older profiles also used this key for the selected Parakeet quantization.
    return caps.asr_engines?.includes(legacy) || ["parakeet", "gigaam", "nemotron", "whisper", "openrouter"].includes(legacy)
      ? legacy : "parakeet";
  }
  return caps.asr_engines?.includes("tinyasr") ? "tinyasr" : "parakeet";
}

export function unavailable(row: EngineRoute) {
  if (!row.selectable) return row.selection_reason || "unsupported";
  const packages = row.packages?.filter(p => p.selected && p.installed);
  if (packages?.length !== 1 || packages[0].restartRequired) return row.packageReason || "package_conflict";
}

export function useListeningRoutes(value: Start) {
  const [caps, setCaps] = useState<Capabilities>();
  const [error, setError] = useState<string>();
  const [attempt, retry] = useState(0);
  useEffect(() => {
    let active = true;
    api.capabilities().then(result => {
      if (!active) return;
      const inventory = result.engine_capabilities;
      if (!Array.isArray(result.asr_engines) || (inventory && (inventory.schema !== 1 || !Array.isArray(inventory.routes)))) {
        throw new ApiError("invalid_response", "engine_capabilities");
      }
      setCaps(result);
      setError(inventory?.reason);
    }).catch(reason => {
      if (active) {
        setCaps(undefined);
        setError(errorText(reason));
      }
    });
    return () => { active = false; };
  }, [attempt]);
  const rows = caps?.engine_capabilities ? caps.engine_capabilities.routes.filter(row => row.mode === "offline") : [];
  const legacy: ListenEngine[] = ["", "openrouter", "fal"];
  if (caps?.asr_engines) legacy.splice(1, 0, ...caps.asr_engines as ListenEngine[]);
  const studio = defaultAsrEngine(caps);
  const asr = value.profiles?.asr;
  const engine = value.engine || studio;
  const whisper = asr ? rows.some(row => row.route_id === asr.route_id && row.family === "crisperwhisper") : engine === "whisper";
  const local = asr ? !whisper : !!engine && !whisper && !!caps?.asr_engines?.includes(engine);
  const invalid = tasks.some(task => {
    const chosen = value.profiles?.[task];
    return chosen && !rows.some(row => row.task === task && row.route_id === chosen.route_id && !unavailable(row)
      && (!chosen.targetId || chosen.targetId === (row.requestedTargetId || row.plannedTargetId)));
  }) || (!asr && !legacy.includes(value.engine));
  const unsupportedLanguage = !asrLanguageChoices(rows, asr?.route_id).includes(value.lang);
  return { rows, legacy, whisper, local, invalid, unsupportedLanguage, error, refresh: () => retry(n => n + 1) };
}
