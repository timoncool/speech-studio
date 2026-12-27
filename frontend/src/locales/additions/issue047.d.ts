import type translations from "./issue047.json";

declare module "../additions" {
  interface LocaleAdditions {
    issue047: typeof translations.en;
  }
}
