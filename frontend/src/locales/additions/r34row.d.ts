import type r34row from "./r34row.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34row: typeof r34row.en;
  }
}
