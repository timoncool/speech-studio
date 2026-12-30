import type stressPanel from "./stressPanel.json";

declare module "../additions" {
  interface LocaleAdditions {
    stressPanel: typeof stressPanel.en;
  }
}
