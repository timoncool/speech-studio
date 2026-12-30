import type pr036reset from "./pr036reset.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr036reset: typeof pr036reset.en;
  }
}
