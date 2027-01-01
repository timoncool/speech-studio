import type r34route from "./r34route.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34route: typeof r34route.en;
  }
}
