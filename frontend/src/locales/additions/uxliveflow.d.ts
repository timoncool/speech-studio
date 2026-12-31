import type uxliveflow from "./uxliveflow.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxliveflow: typeof uxliveflow.en;
  }
}
