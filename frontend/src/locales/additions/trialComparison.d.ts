import type trialComparison from "./trialComparison.json";

declare module "../additions" {
  interface LocaleAdditions {
    trialComparison: typeof trialComparison.en;
  }
}
