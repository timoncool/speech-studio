import type uxspeakerpreview from "./uxspeakerpreview.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxspeakerpreview: typeof uxspeakerpreview.en;
  }
}
