import type queue84 from "./queue84.json";

declare module "../additions" {
  interface LocaleAdditions {
    queue84: typeof queue84.en;
  }
}
