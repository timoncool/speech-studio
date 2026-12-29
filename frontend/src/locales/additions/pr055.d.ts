import type pr055 from "./pr055.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr055: typeof pr055.en;
  }
}
