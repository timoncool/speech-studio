import type { ModelRoute } from "./modelRoutes";

export const ASR_LANGUAGES: readonly string[] = [
  "auto", "ru", "en", "uk", "be", "de", "fr", "es", "it", "pt", "pl", "zh", "ja", "ko",
];

type AsrRoute = Pick<ModelRoute, "task" | "route_id" | "languages" | "profile_slug" | "model"> & {
  family?: string | null;
  engine?: string;
};

export function asrLanguageChoices(routes: readonly AsrRoute[], id?: string | null): readonly string[] {
  const route = id && routes.find(row => row.task === "asr" && row.route_id === id);
  if (!route) return ASR_LANGUAGES;
  const tiny = route.profile_slug === "tinyasr" || route.family === "tinyasr"
    || route.engine === "tinyasr" || route.model === "tinyasr-en-ru-uk";
  const languages = route.languages;
  if (!languages?.length) return tiny ? ["en", "ru", "uk"] : ASR_LANGUAGES;
  if (!Array.isArray(languages)) return [];
  return [...new Set(languages.filter(code => typeof code === "string" && code.trim())
    .map(code => code.trim().toLowerCase())
    .filter(code => !tiny || ["en", "ru", "uk"].includes(code)))];
}
