import type ru2 from "./ru2.json";

declare module "../additions" {
  interface LocaleAdditions {
    ru2: typeof ru2.en;
  }
}
