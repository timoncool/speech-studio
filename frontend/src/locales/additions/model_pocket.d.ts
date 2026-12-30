import type modelPocket from "./model_pocket.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_pocket: typeof modelPocket.en;
  }
}
