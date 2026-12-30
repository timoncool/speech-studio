import type gradium from "./model_gradium.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_gradium: typeof gradium.en;
  }
}
