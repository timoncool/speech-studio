import type modelTinyAsr from "./model_tinyasr.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_tinyasr: typeof modelTinyAsr.en;
  }
}
