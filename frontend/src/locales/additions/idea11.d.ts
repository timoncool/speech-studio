import type idea11 from "./idea11.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea11: typeof idea11.en;
  }
}
