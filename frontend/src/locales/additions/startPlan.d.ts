import type startPlan from "./startPlan.json";
declare module "../additions" {
  interface LocaleAdditions {
    startPlan: typeof startPlan.en;
  }
}
