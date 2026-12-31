import type uxdelivery from "./uxdelivery.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxdelivery: typeof uxdelivery.en;
  }
}
