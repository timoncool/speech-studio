import type cohere from "./model_tcpp_cohere.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_tcpp_cohere: typeof cohere.en;
  }
}
