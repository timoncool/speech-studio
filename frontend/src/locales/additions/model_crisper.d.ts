import type modelCrisper from "./model_crisper.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_crisper: typeof modelCrisper.en;
  }
}
