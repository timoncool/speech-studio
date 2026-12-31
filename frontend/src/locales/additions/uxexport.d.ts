import type uxexport from "./uxexport.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxexport: typeof uxexport.en;
  }
}
