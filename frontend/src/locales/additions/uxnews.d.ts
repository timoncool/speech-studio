import type uxnews from "./uxnews.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxnews: typeof uxnews.en;
  }
}
