import type model_rvc from "./model_rvc.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_rvc: typeof model_rvc.en;
  }
}
