import type drama from "./model_delta_drama.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_delta_drama: typeof drama.en;
  }
}
