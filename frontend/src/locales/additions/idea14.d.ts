import type idea14 from "./idea14.json";

declare module "../additions" {
  interface LocaleAdditions {
    idea14: typeof idea14.en;
  }
}
