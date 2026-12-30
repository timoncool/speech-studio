import type fluid from "./model_fluid.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_fluid: typeof fluid.en;
  }
}
