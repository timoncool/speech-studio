import type r34quickasr from "./r34quickasr.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34quickasr: typeof r34quickasr.en;
  }
}
