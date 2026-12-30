import type blockTagMenu from "./blockTagMenu.json";

declare module "../additions" {
  interface LocaleAdditions {
    blockTagMenu: typeof blockTagMenu.en;
  }
}
