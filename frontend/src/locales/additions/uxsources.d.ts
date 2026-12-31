import type uxsources from "./uxsources.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxsources: typeof uxsources.en;
  }
}
