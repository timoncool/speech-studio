import type idea02 from "./idea02.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea02: typeof idea02.en;
  }
}
