import type uxresources from "./uxresources.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxresources: typeof uxresources.en;
  }
}
