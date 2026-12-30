import type turnLevel from "./turnLevel.json";

declare module "../additions" {
  interface LocaleAdditions {
    turnLevel: typeof turnLevel.en;
  }
}
