import type uxsample from "./uxsample.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxsample: typeof uxsample.en;
  }
}
