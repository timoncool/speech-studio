import type yoBackups from "./yoBackups.json";

declare module "../additions" {
  interface LocaleAdditions {
    yoBackups: typeof yoBackups.en;
  }
}
