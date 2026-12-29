import type idea10 from "./idea10.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea10: typeof idea10.en;
  }
}
