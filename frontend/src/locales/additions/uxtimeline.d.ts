import type uxtimeline from "./uxtimeline.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxtimeline: typeof uxtimeline.en;
  }
}
