import type tinyasrLive from "./model_tinyasr_live.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_tinyasr_live: typeof tinyasrLive.en;
  }
}
