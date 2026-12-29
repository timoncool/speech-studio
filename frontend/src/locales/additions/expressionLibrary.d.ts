import type expressionLibrary from "./expressionLibrary.json";

declare module "../additions" {
  interface LocaleAdditions {
    expressionLibrary: typeof expressionLibrary.en;
  }
}
