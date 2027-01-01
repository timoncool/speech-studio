import type r34live from "./r34live.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34live: typeof r34live.en;
  }
}
