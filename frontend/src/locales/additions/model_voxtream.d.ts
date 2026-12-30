import type voxtream from "./model_voxtream.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_voxtream: typeof voxtream.en;
  }
}
