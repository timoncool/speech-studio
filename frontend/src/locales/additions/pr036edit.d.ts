import type pr036edit from "./pr036edit.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr036edit: typeof pr036edit.en;
  }
}
