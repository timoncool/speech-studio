import type uxpronounce from "./uxpronounce.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxpronounce: typeof uxpronounce.en;
  }
}
