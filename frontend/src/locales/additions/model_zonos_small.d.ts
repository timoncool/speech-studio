import type model_zonos_small from "./model_zonos_small.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_zonos_small: typeof model_zonos_small.en;
  }
}
