import type pr024 from "./pr024.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr024: typeof pr024.en;
  }
}
