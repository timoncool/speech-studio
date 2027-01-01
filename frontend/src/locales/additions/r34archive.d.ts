import type r34archive from "./r34archive.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34archive: typeof r34archive.en;
  }
}
