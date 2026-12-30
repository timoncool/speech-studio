import type roleReview from "./roleReview.json";

declare module "../additions" {
  interface LocaleAdditions {
    roleReview: typeof roleReview.en;
  }
}
