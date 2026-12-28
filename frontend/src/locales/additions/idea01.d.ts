import type idea01 from "./idea01.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea01: typeof idea01.en;
  }
}
