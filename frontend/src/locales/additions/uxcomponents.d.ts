import type uxcomponents from "./uxcomponents.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxcomponents: typeof uxcomponents.en;
  }
}
