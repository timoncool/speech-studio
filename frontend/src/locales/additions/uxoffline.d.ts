import type uxoffline from "./uxoffline.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxoffline: typeof uxoffline.en;
  }
}
