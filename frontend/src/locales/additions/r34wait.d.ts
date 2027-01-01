import type r34wait from "./r34wait.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34wait: typeof r34wait.en;
  }
}
