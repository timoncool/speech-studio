import type uxdirector from "./uxdirector.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxdirector: typeof uxdirector.en;
  }
}
