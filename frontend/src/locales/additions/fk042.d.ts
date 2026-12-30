import type fk042 from "./fk042.json";

declare module "../additions" {
  interface LocaleAdditions {
    fk042: typeof fk042.en;
  }
}
