import type model_confucius from "./model_confucius.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_confucius: typeof model_confucius.en;
  }
}
