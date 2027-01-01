import type r34stages from "./r34stages.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34stages: typeof r34stages.en;
  }
}
