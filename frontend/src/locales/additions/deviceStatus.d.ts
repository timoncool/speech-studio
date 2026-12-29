import type deviceStatus from "./deviceStatus.json";

declare module "../additions" {
  interface LocaleAdditions {
    deviceStatus: typeof deviceStatus.en;
  }
}
