import type uxmodels from "./uxmodels.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxmodels: typeof uxmodels.en;
  }
}
