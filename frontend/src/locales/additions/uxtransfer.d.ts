import type uxtransfer from "./uxtransfer.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxtransfer: typeof uxtransfer.en;
  }
}
