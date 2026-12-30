import type dictationTinyAsr from "./dictationTinyAsr.json";

declare module "../additions" {
  interface LocaleAdditions {
    dictationTinyAsr: typeof dictationTinyAsr.en;
  }
}
