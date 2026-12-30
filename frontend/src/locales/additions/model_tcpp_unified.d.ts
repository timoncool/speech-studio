import type model_tcpp_unified from "./model_tcpp_unified.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_tcpp_unified: typeof model_tcpp_unified.en;
  }
}
