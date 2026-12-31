import type uxtranscript from "./uxtranscript.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxtranscript: typeof uxtranscript.en;
  }
}
