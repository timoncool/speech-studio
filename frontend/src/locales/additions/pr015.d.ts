import type pr015 from "./pr015.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr015: typeof pr015.en;
  }
}
