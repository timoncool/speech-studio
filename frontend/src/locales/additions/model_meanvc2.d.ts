import type model_meanvc2 from "./model_meanvc2.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_meanvc2: typeof model_meanvc2.en;
  }
}
