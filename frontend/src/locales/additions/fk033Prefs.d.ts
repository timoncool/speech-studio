import type fk033Prefs from "./fk033Prefs.json";

declare module "../additions" {
  interface LocaleAdditions {
    fk033Prefs: typeof fk033Prefs.en;
  }
}
