import type model_spk from "./model_spk.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_spk: typeof model_spk.en;
  }
}
