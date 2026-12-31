import type uxrenders from "./uxrenders.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxrenders: typeof uxrenders.en;
  }
}
