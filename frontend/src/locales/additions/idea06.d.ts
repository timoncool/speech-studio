import type idea06 from "./idea06.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea06: typeof idea06.en;
  }
}
