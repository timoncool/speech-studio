import type asrLanguageChoices from "./asrLanguageChoices.json";

declare module "../additions" {
  interface LocaleAdditions {
    asrLanguageChoices: typeof asrLanguageChoices.en;
  }
}
