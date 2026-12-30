import type modelDramaNv from "./model_drama_nv.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_drama_nv: typeof modelDramaNv.en;
  }
}
