import type voiceviews from "./voiceviews.json";

declare module "../additions" {
  interface LocaleAdditions {
    voiceviews: typeof voiceviews.en;
  }
}
