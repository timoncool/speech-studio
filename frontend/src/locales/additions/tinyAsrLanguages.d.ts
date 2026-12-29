import type tinyAsrLanguages from "./tinyAsrLanguages.json";

declare module "../additions" {
  interface LocaleAdditions {
    tinyAsrLanguages: typeof tinyAsrLanguages.en;
  }
}
