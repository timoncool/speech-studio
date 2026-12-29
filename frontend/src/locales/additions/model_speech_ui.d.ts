import type modelSpeech from "./model_speech_ui.json";

declare module "../additions" {
  interface LocaleAdditions {
    modelSpeech: typeof modelSpeech.en;
  }
}
