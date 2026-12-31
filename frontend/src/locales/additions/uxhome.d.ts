import type uxhome from "./uxhome.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxhome: typeof uxhome.en;
  }
}
