import type amphion from "./amphion.json";

declare module "../additions" {
  interface LocaleAdditions {
    amphion: typeof amphion.en;
  }
}
