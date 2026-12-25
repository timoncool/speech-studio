import type fk003 from "./fk003.json";

declare module "../additions" {
  interface LocaleAdditions {
    fk003: typeof fk003.en;
  }
}
