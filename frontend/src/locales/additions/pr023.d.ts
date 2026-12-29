import type pr023 from "./pr023.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr023: typeof pr023.en;
  }
}
