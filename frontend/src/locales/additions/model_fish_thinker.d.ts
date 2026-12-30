import type fishThinker from "./model_fish_thinker.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_fish_thinker: typeof fishThinker.en;
  }
}
