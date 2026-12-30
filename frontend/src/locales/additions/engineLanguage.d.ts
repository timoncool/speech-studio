import type engineLanguage from "./engineLanguage.json";

declare module "../additions" {
  interface LocaleAdditions {
    engineLanguage: typeof engineLanguage.en;
  }
}
