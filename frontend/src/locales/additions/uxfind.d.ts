import type uxfind from "./uxfind.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxfind: typeof uxfind.en;
  }
}
