import type fk008 from "./fk008.json";

declare module "../additions" {
  interface LocaleAdditions {
    fk008: typeof fk008.en;
  }
}
