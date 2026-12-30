import type firstActingRole from "./firstActingRole.json";

declare module "../additions" {
  interface LocaleAdditions {
    firstActingRole: typeof firstActingRole.en;
  }
}
