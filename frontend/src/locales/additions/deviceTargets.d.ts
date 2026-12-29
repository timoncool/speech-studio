import type deviceTargets from "./deviceTargets.json";

declare module "../additions" {
  interface LocaleAdditions {
    deviceTargets: typeof deviceTargets.en;
  }
}
