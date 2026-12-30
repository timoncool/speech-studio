import type styleAxes from "./styleAxes.json";

declare module "../additions" {
  interface LocaleAdditions {
    styleAxes: typeof styleAxes.en;
  }
}
