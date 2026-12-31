import type uxreport from "./uxreport.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxreport: typeof uxreport.en;
  }
}
