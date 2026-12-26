import type pr032 from "./pr032.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr032: typeof pr032.en;
  }
}
