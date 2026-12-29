import type idea09 from "./idea09.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea09: typeof idea09.en;
  }
}
