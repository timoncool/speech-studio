import type model_seed_vc from "./model_seed_vc.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_seed_vc: typeof model_seed_vc.en;
  }
}
