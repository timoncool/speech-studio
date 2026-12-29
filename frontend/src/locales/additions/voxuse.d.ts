import type voxuse from "./voxuse.json";

declare module "../additions" {
  interface LocaleAdditions {
    voxuse: typeof voxuse.en;
  }
}
