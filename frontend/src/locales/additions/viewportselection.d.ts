import type viewportselection from "./viewportselection.json";

declare module "../additions" {
  interface LocaleAdditions {
    viewportselection: typeof viewportselection.en;
  }
}
