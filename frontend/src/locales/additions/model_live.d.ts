import type modelLive from "./model_live.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_live: typeof modelLive.en;
  }
}
