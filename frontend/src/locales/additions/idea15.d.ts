import type idea15 from "./idea15.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea15: typeof idea15.en;
  }
}
