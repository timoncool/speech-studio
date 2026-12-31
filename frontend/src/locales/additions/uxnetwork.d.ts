import type uxnetwork from "./uxnetwork.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxnetwork: typeof uxnetwork.en;
  }
}
