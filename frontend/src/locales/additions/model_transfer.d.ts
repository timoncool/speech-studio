import type model_transfer from "./model_transfer.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_transfer: typeof model_transfer.en;
  }
}
