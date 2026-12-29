import type voxsetup from "./voxsetup.json";

declare module "../additions" {
  interface LocaleAdditions {
    voxsetup: typeof voxsetup.en;
  }
}
