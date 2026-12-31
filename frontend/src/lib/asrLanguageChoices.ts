import type { ModelRoute } from "./modelRoutes";
import availableLanguages from "./tinyAsrPackLanguages.json";

export const ASR_LANGUAGES: readonly string[] = [
  "auto", "ru", "en", "uk", "be", "de", "fr", "es", "it", "pt", "pl", "zh", "ja", "ko",
];

type AsrRoute = Pick<ModelRoute, "task" | "route_id" | "languages" | "profile_slug" | "model"> & {
  family?: string | null;
  engine?: string;
  packages?: ModelRoute["packages"];
};

export function asrLanguageChoices(routes: readonly AsrRoute[], id?: string | null): readonly string[] {
  const route = id && routes.find(row => row.task === "asr" && row.route_id === id);
  if (!route) return ASR_LANGUAGES;
  const support: Record<string, string[]> = availableLanguages;
  const selected = route.packages?.filter(pkg => pkg.selected) ?? [];
  const packageId = selected.length === 1 ? selected[0].unitId : route.model;
  const tiny = route.profile_slug === "tinyasr" || route.family === "tinyasr"
    || route.engine === "tinyasr" || route.model.startsWith("tinyasr-") || packageId.startsWith("tinyasr-");
  const languages = route.languages;
  if (tiny) {
    const supported = support[packageId] || (!packageId || packageId === "tinyasr" ? support["tinyasr-en-ru-uk"] : undefined);
    if (!supported) return [];
    if (languages == null || Array.isArray(languages) && !languages.length) return supported;
    if (!Array.isArray(languages)) return [];
    const offered = new Set(languages.filter(code => typeof code === "string").map(code => code.trim().toLowerCase()));
    return supported.filter(code => offered.has(code.toLowerCase()));
  }
  if (!languages?.length) return ASR_LANGUAGES;
  if (!Array.isArray(languages)) return [];
  return [...new Set(languages.filter(code => typeof code === "string" && code.trim())
    .map(code => code.trim().toLowerCase()))];
}
