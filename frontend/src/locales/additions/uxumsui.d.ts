import type uxumsui from "./uxumsui.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxumsui: typeof uxumsui.en;
  }
}
