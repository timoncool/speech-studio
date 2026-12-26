import type mcpProfiles from "./mcpProfiles.json";

declare module "../additions" {
  interface LocaleAdditions {
    mcpProfiles: typeof mcpProfiles.en;
  }
}
