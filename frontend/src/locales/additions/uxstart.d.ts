import type uxstart from "./uxstart.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxstart: typeof uxstart.en;
  }
}
