import type uxhistory from "./uxhistory.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxhistory: typeof uxhistory.en;
  }
}
