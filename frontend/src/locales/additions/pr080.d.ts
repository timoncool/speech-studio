import type pr080 from "./pr080.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr080: typeof pr080.en;
  }
}
