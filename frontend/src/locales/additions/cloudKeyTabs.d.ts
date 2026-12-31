import type cloudKeyTabs from "./cloudKeyTabs.json";

declare module "../additions" {
  interface LocaleAdditions {
    cloudKeyTabs: typeof cloudKeyTabs.en;
  }
}
