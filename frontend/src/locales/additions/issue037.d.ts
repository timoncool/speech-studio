import type issue037 from "./issue037.json";

declare module "../additions" {
  interface LocaleAdditions {
    issue037: typeof issue037.en;
  }
}
