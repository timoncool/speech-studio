import type giga from "./model_delta_giga_asr.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_delta_giga_asr: typeof giga.en;
  }
}
