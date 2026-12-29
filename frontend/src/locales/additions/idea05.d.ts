import type idea05 from "./idea05.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea05: typeof idea05.en;
  }
}
