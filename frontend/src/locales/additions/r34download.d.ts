import type r34download from "./r34download.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34download: typeof r34download.en;
  }
}
