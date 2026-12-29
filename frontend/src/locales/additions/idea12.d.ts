import type idea12 from "./idea12.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea12: typeof idea12.en;
  }
}
