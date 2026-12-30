import type mini from "./model_zonos_mini.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_zonos_mini: typeof mini.en;
  }
}
