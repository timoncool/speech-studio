import type model_haru from "./model_haru.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_haru: typeof model_haru.en;
  }
}
