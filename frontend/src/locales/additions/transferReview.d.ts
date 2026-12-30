import type transferReview from "./transferReview.json";

declare module "../additions" {
  interface LocaleAdditions {
    transferReview: typeof transferReview.en;
  }
}
