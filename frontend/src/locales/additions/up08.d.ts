import type up08 from "./up08.json";

declare module "../additions" {
  interface LocaleAdditions {
    up08: typeof up08.en;
  }
}
