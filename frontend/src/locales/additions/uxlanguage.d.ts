import type uxlanguage from "./uxlanguage.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxlanguage: typeof uxlanguage.en;
  }
}
