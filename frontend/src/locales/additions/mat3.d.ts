import type mat3 from "./mat3.json";

declare module "../additions" {
  interface LocaleAdditions {
    mat3: typeof mat3.en;
  }
}
