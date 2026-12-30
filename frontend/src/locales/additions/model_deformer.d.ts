import type model_deformer from "./model_deformer.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_deformer: typeof model_deformer.en;
  }
}
