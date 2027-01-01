import type r34folder from "./r34folder.json";

declare module "../additions" {
  interface LocaleAdditions {
    r34folder: typeof r34folder.en;
  }
}
