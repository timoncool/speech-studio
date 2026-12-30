import type { TFunction } from "i18next";
import type { Selection, SetupStatus } from "./api";
import type { AudioSetupResult } from "./audioMigration";
import { modelRoutes } from "./modelRoutes";

export const retiredEngine = (id: string) => /^transcribe(?:-engine(?:-|$)|\.cpp$)/.test(id);
export const audioBuild = (id: string) => /^audiocpp-(cuda13|cuda12|vulkan|cpu)$/.test(id);

export function audioSetup(status: SetupStatus, t: TFunction, error: string | null): AudioSetupResult {
  const routes = modelRoutes(status);
  const current = routes?.filter(route => !retiredEngine(route.engine)
    && !route.packages.some(pkg => retiredEngine(pkg.unitId)));
  const removed = current?.length !== routes?.length;
  const legacy = removed || status.components.some(c => retiredEngine(c.id))
    || status.updates?.some(update => retiredEngine(update.id));
  const builds = status.components.filter(c => audioBuild(c.id));
  const available = new Set(current?.flatMap(route =>
    route.engine === "audio.cpp" && route.task === "asr" && route.usable && route.backend
      ? [route.backend] : []));
  const installed = builds.filter(c => c.installed).map(c => c.name);
  const messages: string[] = [];
  if (legacy) messages.push(t("audioMigration.retired"));
  if (!error && (legacy || builds.length || current?.some(r => r.engine === "audio.cpp" && r.task === "asr"))) {
    if (available.size) messages.push(t("audioMigration.available", { list: [...available].join(", ") }));
    else {
      if (installed.length) messages.push(t("audioMigration.installed", { list: installed.join(", ") }));
      messages.push(t("audioMigration.unavailable"));
    }
  }
  const filtered = {
    ...status,
    components: status.components.filter(c => !retiredEngine(c.id)),
    updates: status.updates?.filter(update => !retiredEngine(update.id)),
    ...(removed && { engine_capabilities: { schema: 1, routes: current } }),
  };
  return { status: legacy ? filtered : status, notice: messages.join(" ") };
}

// Инверсия backend component_selection: id варианта -> (слот active.json, значение). Нужна, чтобы
// показать в дропдауне РЕАЛЬНО активный вариант (а не «первый установленный»), совпадая с тем, что
// резолвится при генерации.
const VARIANT_SLOT: Record<string, [string, string]> = {
  higgs: ["tts", "q8_0"], "higgs-q6_k": ["tts", "q6_k"], "higgs-q4_k_m": ["tts", "q4_k_m"],
  "qwen3-tts": ["qwen_tts_quant", "Q4_K_M"], "qwen3-tts-q8_0": ["qwen_tts_quant", "Q8_0"],
  parakeet: ["asr", "int8"],
  "parakeet-ultra": ["asr", "ultra-int8"],
  "asr-gguf-gigaam-v4": ["asr", "v4"],
  "asr-gguf-gigaam-multilingual": ["asr", "multilingual"],
  gemma: ["mt", "q4_0"], "gemma-q5_0": ["mt", "q5_0"], "gemma-q6_k": ["mt", "q6_k"], "gemma-q8_0": ["mt", "q8_0"],
  roformer: ["sep", "Q8_0"], "roformer-q5": ["sep", "Q5_0"], "roformer-q4": ["sep", "Q4_0"],
};
// Какой из ids сейчас активен по выбору (active.json из capabilities.selection).
export const activeVariantId = (ids: string[], sel: Selection): string | undefined =>
  ids.find((id) => { const m = VARIANT_SLOT[id]; return !!m && sel[m[0]] === m[1]; });

export type VariantI18n = Record<string, { label: "asrVariant.int8" | "asrVariant.ultraInt8" | "asrVariant.gigaamV4" | "asrVariant.gigaamMultilingual"; hint: "asrVariant.int8Hint" | "asrVariant.ultraInt8Hint" | "asrVariant.gigaamV4Hint" | "asrVariant.gigaamMultilingualHint" }>;
// Варианты Parakeet: базовая модель NVIDIA и Ultra — её дообученная Moondream версия.
export const ASR_VARIANT_I18N: VariantI18n = {
  parakeet: { label: "asrVariant.int8", hint: "asrVariant.int8Hint" },
  "parakeet-ultra": { label: "asrVariant.ultraInt8", hint: "asrVariant.ultraInt8Hint" },
};
// Варианты GigaAM (Сбер) на audio.cpp: v4 — русский, Multilingual v2 — 21 язык.
export const GIGAAM_VARIANT_I18N: VariantI18n = {
  "asr-gguf-gigaam-v4": { label: "asrVariant.gigaamV4", hint: "asrVariant.gigaamV4Hint" },
  "asr-gguf-gigaam-multilingual": { label: "asrVariant.gigaamMultilingual", hint: "asrVariant.gigaamMultilingualHint" },
};
