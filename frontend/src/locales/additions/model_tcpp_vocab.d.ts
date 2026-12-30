import type vocabulary from "./model_tcpp_vocab.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_tcpp_vocab: typeof vocabulary.en;
  }
}
