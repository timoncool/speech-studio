import type idea13 from "./idea13.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea13: typeof idea13.en;
  }
}
