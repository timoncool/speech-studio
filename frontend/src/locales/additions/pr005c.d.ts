import type pr005c from "./pr005c.json";

declare module "../additions" {
  interface LocaleAdditions {
    pr005c: typeof pr005c.en;
  }
}
