import type audio8 from "./model_delta_audio8.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_delta_audio8: typeof audio8.en;
  }
}
