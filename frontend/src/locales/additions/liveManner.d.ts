import type liveManner from "./liveManner.json";

declare module "../additions" {
  interface LocaleAdditions {
    liveManner: typeof liveManner.en;
  }
}
