import type talkConnect from "./talkConnect.json";

declare module "../additions" {
  interface LocaleAdditions {
    talkConnect: typeof talkConnect.en;
  }
}
