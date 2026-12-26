import type voxclips from "./voxclips.json";

declare module "../additions" {
  interface LocaleAdditions {
    voxclips: typeof voxclips.en;
  }
}
