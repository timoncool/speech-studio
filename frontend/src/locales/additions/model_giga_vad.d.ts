import type model_giga_vad from "./model_giga_vad.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_giga_vad: typeof model_giga_vad.en;
  }
}
