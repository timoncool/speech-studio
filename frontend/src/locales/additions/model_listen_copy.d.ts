import type modelListenCopy from "./model_listen_copy.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_listen_copy: typeof modelListenCopy.en;
  }
}
