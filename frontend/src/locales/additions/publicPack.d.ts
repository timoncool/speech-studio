import type publicPack from "./publicPack.json";

declare module "../additions" {
  interface LocaleAdditions {
    publicPack: typeof publicPack.en;
  }
}
