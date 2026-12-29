import type pr065 from "./pr065.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr065: typeof pr065.en;
  }
}
