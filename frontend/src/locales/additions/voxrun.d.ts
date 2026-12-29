import type voxrun from "./voxrun.json";

declare module "../additions" {
  interface LocaleAdditions {
    voxrun: typeof voxrun.en;
  }
}
