import type model_tcpp_sava from "./model_tcpp_sava.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_tcpp_sava: typeof model_tcpp_sava.en;
  }
}
