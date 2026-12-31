import type uxbatch from "./uxbatch.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxbatch: typeof uxbatch.en;
  }
}
