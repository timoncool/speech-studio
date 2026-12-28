import type idea03 from "./idea03.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea03: typeof idea03.en;
  }
}
