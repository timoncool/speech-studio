import type voicecopies from "./voicecopies.json";

declare module "../additions" {
  interface LocaleAdditions {
    voicecopies: typeof voicecopies.en;
  }
}
