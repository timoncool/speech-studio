import type uxboundary from "./uxboundary.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxboundary: typeof uxboundary.en;
  }
}
