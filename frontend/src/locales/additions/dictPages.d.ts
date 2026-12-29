import type dictPages from "./dictPages.json";

declare module "../additions" {
  interface LocaleAdditions {
    dictPages: typeof dictPages.en;
  }
}
