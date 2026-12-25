import "i18next";
import type { LocaleAdditions } from "./locales/additions";

type Translations = {
  [Name in keyof LocaleAdditions]: (tree: LocaleAdditions[Name]) => void;
}[keyof LocaleAdditions] extends (tree: infer Intersection) => void ? Intersection : never;

declare module "i18next" {
  interface CustomTypeOptions {
    defaultNS: "t";
    resources: { t: Translations };
    strictKeyChecks: true;
  }
}
