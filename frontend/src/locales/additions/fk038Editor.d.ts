import type fk038Editor from "./fk038Editor.json";

declare module "../additions" {
  interface LocaleAdditions {
    fk038Editor: typeof fk038Editor.en;
  }
}
