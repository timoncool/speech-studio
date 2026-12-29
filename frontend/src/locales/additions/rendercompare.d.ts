import type rendercompare from "./rendercompare.json";

declare module "../additions" {
  interface LocaleAdditions {
    rendercompare: typeof rendercompare.en;
  }
}
