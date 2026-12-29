import type modelSettings from "./model_settings.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_settings: typeof modelSettings.en;
  }
}
