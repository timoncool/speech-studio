import type fk040 from "./fk040.json";

declare module "../additions" {
  interface LocaleAdditions {
    fk040: typeof fk040.en;
  }
}
