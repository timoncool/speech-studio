import type hubReport from "./hubReport.json";

declare module "../additions" {
  interface LocaleAdditions {
    hubReport: typeof hubReport.en;
  }
}
