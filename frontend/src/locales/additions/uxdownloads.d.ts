import type uxdownloads from "./uxdownloads.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxdownloads: typeof uxdownloads.en;
  }
}
