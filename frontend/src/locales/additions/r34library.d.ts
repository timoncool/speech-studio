import type r34library from "./r34library.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34library: typeof r34library.en;
  }
}
