import type model_sidon from "./model_sidon.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_sidon: typeof model_sidon.en;
  }
}
