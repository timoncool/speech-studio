import type issue082 from "./issue082.json";

declare module "../additions" {
  interface LocaleAdditions {
    issue082: typeof issue082.en;
  }
}
