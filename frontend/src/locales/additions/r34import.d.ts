import type r34import from "./r34import.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34import: typeof r34import.en;
  }
}
