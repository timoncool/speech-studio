import type personalCopy from "./personalCopy.json";

declare module "../additions" {
  interface LocaleAdditions {
    personalCopy: typeof personalCopy.en;
  }
}
