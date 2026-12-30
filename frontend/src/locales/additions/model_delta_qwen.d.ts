import type modelDeltaQwen from "./model_delta_qwen.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_delta_qwen: typeof modelDeltaQwen.en;
  }
}
