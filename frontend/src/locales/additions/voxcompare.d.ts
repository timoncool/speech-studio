import type voxcompare from "./voxcompare.json";

declare module "../additions" {
  interface LocaleAdditions {
    voxcompare: typeof voxcompare.en;
  }
}
