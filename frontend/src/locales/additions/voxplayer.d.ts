import type voxplayer from "./voxplayer.json";

declare module "../additions" {
  interface LocaleAdditions {
    voxplayer: typeof voxplayer.en;
  }
}
