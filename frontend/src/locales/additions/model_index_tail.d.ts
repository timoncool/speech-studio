import type modelIndexTail from "./model_index_tail.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_index_tail: typeof modelIndexTail.en;
  }
}
