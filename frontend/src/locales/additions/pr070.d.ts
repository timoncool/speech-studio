import type pr070 from "./pr070.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr070: typeof pr070.en;
  }
}
