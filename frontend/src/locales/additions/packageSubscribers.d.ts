import type packageSubscribers from "./packageSubscribers.json";

declare module "../additions" {
  interface LocaleAdditions {
    packageSubscribers: typeof packageSubscribers.en;
  }
}
