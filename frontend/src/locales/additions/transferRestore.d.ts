import type transferRestore from "./transferRestore.json";

declare module "../additions" {
  interface LocaleAdditions {
    transferRestore: typeof transferRestore.en;
  }
}
