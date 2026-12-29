import type fieldDictation from "./fieldDictation.json";

declare module "../additions" {
  interface LocaleAdditions {
    fieldDictation: typeof fieldDictation.en;
  }
}
