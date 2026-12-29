import type talkArchive from "./talkArchive.json";

declare module "../additions" {
  interface LocaleAdditions {
    talkArchive: typeof talkArchive.en;
  }
}
