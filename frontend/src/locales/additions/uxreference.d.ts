import type uxreference from "./uxreference.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxreference: typeof uxreference.en;
  }
}
