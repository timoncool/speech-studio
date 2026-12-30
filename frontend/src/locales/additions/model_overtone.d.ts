import type overtone from "./model_overtone.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_overtone: typeof overtone.en;
  }
}
