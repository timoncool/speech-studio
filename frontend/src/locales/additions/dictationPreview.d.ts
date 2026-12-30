import type dictationPreview from "./dictationPreview.json";

declare module "../additions" {
  interface LocaleAdditions {
    dictationPreview: typeof dictationPreview.en;
  }
}
