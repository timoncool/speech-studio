import type r34stats from "./r34stats.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34stats: typeof r34stats.en;
  }
}
