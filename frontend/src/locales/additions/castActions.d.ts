import type castActions from "./castActions.json";

declare module "../additions" {
  interface LocaleAdditions {
    castActions: typeof castActions.en;
  }
}
