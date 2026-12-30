import type trialReveal from "./trialReveal.json";

declare module "../additions" {
  interface LocaleAdditions {
    trialReveal: typeof trialReveal.en;
  }
}
