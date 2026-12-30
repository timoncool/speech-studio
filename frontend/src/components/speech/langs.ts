import type { EngineCaps } from "../../lib/speech";

/** General choices for contexts without an enumerated engine language list. */
export const LANG_CHOICES = ["auto", "ru", "en", "uk", "de", "fr", "es", "it", "pt", "pl", "zh", "ja", "ko"] as const;

export function engineLanguages(engine: Pick<EngineCaps, "languages"> | null | undefined, current: string) {
  const codes = new Set<string>();
  if (engine?.languages) {
    for (const value of engine.languages) {
      const code = value.trim().toLowerCase();
      if (code && code !== "auto") codes.add(code);
    }
  }
  const known = codes.size > 0;
  const choices: readonly string[] = known ? ["auto", ...codes] : LANG_CHOICES;
  const extra = current && !choices.includes(current) ? current : null;
  return { choices, extra, known, unsupported: known && !!extra };
}
