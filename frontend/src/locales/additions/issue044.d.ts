import type translations from "./issue044.json";

declare module "../additions" {
  interface LocaleAdditions {
    issue044: typeof translations.en;
  }
}
