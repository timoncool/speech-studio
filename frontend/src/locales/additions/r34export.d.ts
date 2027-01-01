import type r34export from "./r34export.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34export: typeof r34export.en;
  }
}
