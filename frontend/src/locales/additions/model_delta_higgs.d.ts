import type model_delta_higgs from "./model_delta_higgs.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_delta_higgs: typeof model_delta_higgs.en;
  }
}
