import type uxassist from "./uxassist.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxassist: typeof uxassist.en;
  }
}
