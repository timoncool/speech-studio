import type providerVersions from "./providerVersions.json";

declare module "../additions" {
  interface LocaleAdditions {
    providerVersions: typeof providerVersions.en;
  }
}
