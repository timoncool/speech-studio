import type pairChoice from "./pairChoice.json";

declare module "../additions" {
  interface LocaleAdditions {
    pairChoice: typeof pairChoice.en;
  }
}
