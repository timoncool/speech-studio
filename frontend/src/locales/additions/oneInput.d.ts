import type oneInput from "./oneInput.json";

declare module "../additions" {
  interface LocaleAdditions {
    oneInput: typeof oneInput.en;
  }
}
