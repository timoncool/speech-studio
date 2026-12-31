import type uxdictdraft from "./uxdictdraft.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxdictdraft: typeof uxdictdraft.en;
  }
}
