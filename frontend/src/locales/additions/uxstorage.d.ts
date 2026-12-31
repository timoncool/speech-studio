import type uxstorage from "./uxstorage.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxstorage: typeof uxstorage.en;
  }
}
