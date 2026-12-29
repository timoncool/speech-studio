import type idea08 from "./idea08.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea08: typeof idea08.en;
  }
}
