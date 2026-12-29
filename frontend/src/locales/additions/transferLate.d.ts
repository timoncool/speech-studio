import type transferLate from "./transferLate.json";

declare module "../additions" {
  interface LocaleAdditions {
    transferLate: typeof transferLate.en;
  }
}
