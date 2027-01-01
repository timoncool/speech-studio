import type r34checksub from "./r34checksub.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34checksub: typeof r34checksub.en;
  }
}
