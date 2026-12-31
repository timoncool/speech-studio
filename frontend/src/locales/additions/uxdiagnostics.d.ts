import type uxdiagnostics from "./uxdiagnostics.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxdiagnostics: typeof uxdiagnostics.en;
  }
}
