import type skin from "./skin.json";
declare module "../additions" {
  interface LocaleAdditions {
    skin: typeof skin.en;
  }
}
