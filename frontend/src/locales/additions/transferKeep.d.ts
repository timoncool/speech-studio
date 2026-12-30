import type transferKeep from "./transferKeep.json";

declare module "../additions" {
  interface LocaleAdditions {
    transferKeep: typeof transferKeep.en;
  }
}
