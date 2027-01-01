import type r34blind from "./r34blind.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34blind: typeof r34blind.en;
  }
}
