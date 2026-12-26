import type pr031voice from "./pr031voice.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr031voice: typeof pr031voice.en;
  }
}
