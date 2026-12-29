import type assistantProvider from "./assistantProvider.json";

declare module "../additions" {
  interface LocaleAdditions {
    assistantProvider: typeof assistantProvider.en;
  }
}
