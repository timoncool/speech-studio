import type r34cloudset from "./r34cloudset.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34cloudset: typeof r34cloudset.en;
  }
}
