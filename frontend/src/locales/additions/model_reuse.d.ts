import type modelReuse from "./model_reuse.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_reuse: typeof modelReuse.en;
  }
}
