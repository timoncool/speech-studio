import type uxliveio from "./uxliveio.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxliveio: typeof uxliveio.en;
  }
}
