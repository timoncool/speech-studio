import type modelTcppDiar from "./model_tcpp_diar.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_tcpp_diar: typeof modelTcppDiar.en;
  }
}
