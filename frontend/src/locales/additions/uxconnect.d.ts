import type uxconnect from "./uxconnect.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxconnect: typeof uxconnect.en;
  }
}
