import type audioMigration from "./audioMigration.json";

declare module "../additions" {
  interface LocaleAdditions {
    audioMigration: typeof audioMigration.en;
  }
}
