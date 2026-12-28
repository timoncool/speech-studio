import type pr052 from "./pr052.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr052: typeof pr052.en;
  }
}
