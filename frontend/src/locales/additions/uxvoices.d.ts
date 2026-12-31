import type uxvoices from "./uxvoices.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxvoices: typeof uxvoices.en;
  }
}
