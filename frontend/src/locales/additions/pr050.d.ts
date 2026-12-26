import type pr050 from "./pr050.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr050: typeof pr050.en;
  }
}
