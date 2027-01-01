import type r34journal from "./r34journal.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34journal: typeof r34journal.en;
  }
}
