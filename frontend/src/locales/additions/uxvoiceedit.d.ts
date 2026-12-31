import type uxvoiceedit from "./uxvoiceedit.json";

declare module "../additions" {
  interface LocaleAdditions {
    uxvoiceedit: typeof uxvoiceedit.en;
  }
}
