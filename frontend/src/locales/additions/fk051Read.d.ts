import type fk051Read from "./fk051Read.json";

declare module "../additions" {
  interface LocaleAdditions {
    fk051Read: typeof fk051Read.en;
  }
}
