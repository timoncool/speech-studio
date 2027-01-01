import type r34prefs from "./r34prefs.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34prefs: typeof r34prefs.en;
  }
}
