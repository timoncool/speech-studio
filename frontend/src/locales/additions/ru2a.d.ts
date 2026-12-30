import type ru2a from "./ru2a.json";

declare module "../additions" {
  interface LocaleAdditions {
    ru2a: typeof ru2a.en;
  }
}
