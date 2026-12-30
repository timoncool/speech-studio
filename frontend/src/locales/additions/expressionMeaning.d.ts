import type expressionMeaning from "./expressionMeaning.json";

declare module "../additions" {
  interface LocaleAdditions {
    expressionMeaning: typeof expressionMeaning.en;
  }
}
