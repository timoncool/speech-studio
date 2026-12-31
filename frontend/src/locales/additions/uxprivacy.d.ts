import type uxprivacy from "./uxprivacy.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxprivacy: typeof uxprivacy.en;
  }
}
