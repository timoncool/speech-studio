import type pr051 from "./pr051.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr051: typeof pr051.en;
  }
}
