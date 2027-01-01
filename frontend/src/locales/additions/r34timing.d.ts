import type r34timing from "./r34timing.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34timing: typeof r34timing.en;
  }
}
