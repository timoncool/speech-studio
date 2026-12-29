import type modelListenUi from "./model_listen_ui.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_listen_ui: typeof modelListenUi.en;
  }
}
