import type pr036repair from "./pr036repair.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr036repair: typeof pr036repair.en;
  }
}
