import type translations from "./uxcast.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxcast: typeof translations.en;
  }
}
