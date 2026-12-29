import type idea04 from "./idea04.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea04: typeof idea04.en;
  }
}
