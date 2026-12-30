import type model_delta_nemo_diar from "./model_delta_nemo_diar.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_delta_nemo_diar: typeof model_delta_nemo_diar.en;
  }
}
