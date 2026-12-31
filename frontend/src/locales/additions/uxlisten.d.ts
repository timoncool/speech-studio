import type uxlisten from "./uxlisten.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxlisten: typeof uxlisten.en;
  }
}
