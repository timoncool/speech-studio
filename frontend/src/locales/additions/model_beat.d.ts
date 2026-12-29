import type model_beat from "./model_beat.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_beat: typeof model_beat.en;
  }
}
