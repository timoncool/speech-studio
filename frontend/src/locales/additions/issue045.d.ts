import type translations from "./issue045.json";

declare module "../additions" {
  interface LocaleAdditions {
    issue045: typeof translations.en;
  }
}
