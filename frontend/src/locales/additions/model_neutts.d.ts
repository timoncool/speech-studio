import type model_neutts from "./model_neutts.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_neutts: typeof model_neutts.en;
  }
}
