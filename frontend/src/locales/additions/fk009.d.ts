import type fk009 from "./fk009.json";

declare module "../additions" {
  interface LocaleAdditions {
    fk009: typeof fk009.en;
  }
}
