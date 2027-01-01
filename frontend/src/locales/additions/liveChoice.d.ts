import type liveChoice from "./liveChoice.json";

declare module "../additions" {
  interface LocaleAdditions {
    liveChoice: typeof liveChoice.en;
  }
}
