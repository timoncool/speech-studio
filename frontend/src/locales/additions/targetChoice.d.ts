import type targetChoice from "./targetChoice.json";

declare module "../additions" {
  interface LocaleAdditions {
    targetChoice: typeof targetChoice.en;
  }
}
