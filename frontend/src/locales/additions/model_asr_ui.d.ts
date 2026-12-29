import type modelAsr from "./model_asr_ui.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_asr_ui: typeof modelAsr.en;
  }
}
