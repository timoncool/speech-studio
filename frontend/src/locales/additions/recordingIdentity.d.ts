import type recordingIdentity from "./recordingIdentity.json";

declare module "../additions" {
  interface LocaleAdditions {
    recordingIdentity: typeof recordingIdentity.en;
  }
}
