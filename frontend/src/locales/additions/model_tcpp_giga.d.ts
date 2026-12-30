import type model_tcpp_giga from "./model_tcpp_giga.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_tcpp_giga: typeof model_tcpp_giga.en;
  }
}
