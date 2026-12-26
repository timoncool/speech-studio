import type idea07 from "./idea07.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea07: typeof idea07.en;
  }
}
