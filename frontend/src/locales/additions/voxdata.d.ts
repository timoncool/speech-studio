import type voxdata from "./voxdata.json";

declare module "../additions" {
  interface LocaleAdditions {
    voxdata: typeof voxdata.en;
  }
}
