import type idea16 from "./idea16.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea16: typeof idea16.en;
  }
}
