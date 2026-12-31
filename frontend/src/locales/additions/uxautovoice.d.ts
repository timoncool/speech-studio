import type uxautovoice from "./uxautovoice.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxautovoice: typeof uxautovoice.en;
  }
}
