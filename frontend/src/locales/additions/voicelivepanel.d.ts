import type voicelivepanel from "./voicelivepanel.json";

declare module "../additions" {
  interface LocaleAdditions {
    voicelivepanel: typeof voicelivepanel.en;
  }
}
