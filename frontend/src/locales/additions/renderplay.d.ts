import type renderplay from "./renderplay.json";

declare module "../additions" {
  interface LocaleAdditions {
    renderplay: typeof renderplay.en;
  }
}
