import en from "./en.json";
import ru from "./ru.json";
import zh from "./zh.json";
import es from "./es.json";
import pt from "./pt.json";
import fr from "./fr.json";
import tr from "./tr.json";
import type mat3 from "./additions/mat3.json";

export const LANGS = ["en", "ru", "zh", "es", "pt", "fr", "tr"] as const;
export type Lang = (typeof LANGS)[number];
export const baseBundles = { en, ru, zh, es, pt, fr, tr };

// The base participates in the intersection without reserving a package name.
declare const baseLocale: unique symbol;
export interface LocaleAdditions {
  mat3: typeof mat3.en;
  [baseLocale]: typeof en;
}

type Branch = Record<string, unknown>;
const isBranch = (value: unknown): value is Branch =>
  typeof value === "object" && value !== null && !Array.isArray(value);

function merge(target: Branch, source: unknown, context: string, path = "") {
  if (!isBranch(source)) throw new Error(`${context}: expected object at ${path || "<root>"}`);
  for (const [key, value] of Object.entries(source)) {
    const next = path ? `${path}.${key}` : key;
    if (!key.trim() || key.includes(".") || ["__proto__", "prototype", "constructor"].includes(key)) {
      throw new Error(`${context}: unsafe key "${next}"`);
    }
    const current = Object.hasOwn(target, key) ? target[key] : undefined;
    if (current !== undefined && !(isBranch(current) && isBranch(value))) {
      throw new Error(`${context}: conflict at ${next}`);
    }
    if (isBranch(value)) {
      const child = isBranch(current) ? current : {};
      merge(child, value, context, next);
      target[key] = child;
    } else if (typeof value === "string") {
      target[key] = value;
    } else if (Array.isArray(value) && value.every((item) => typeof item === "string")) {
      target[key] = value.slice();
    } else {
      throw new Error(`${context}: invalid translation at ${next}`);
    }
  }
}

export function buildBundles(base: Record<Lang, Branch>, additions: Record<string, unknown>) {
  const result = { ...base };
  // Turkish translations are staged, not yet a selectable interface language.
  const stagedTurkish: Branch = {};
  for (const lang of LANGS) {
    result[lang] = {};
    merge(result[lang], base[lang], `base:${lang}`);
  }
  for (const [name, pack] of Object.entries(additions)) {
    if (!isBranch(pack)) throw new Error(`${name}: expected language map at <root>`);
    for (const lang of Object.keys(pack)) {
      if (lang === "tr") continue;
      if (!LANGS.some((known) => known === lang)) throw new Error(`${name}:${lang}: unexpected language at <root>`);
    }
    for (const lang of LANGS) {
      if (!Object.hasOwn(pack, lang)) throw new Error(`${name}:${lang}: missing language at <root>`);
      merge(result[lang], pack[lang], `${name}:${lang}`);
    }
    if (Object.hasOwn(pack, "tr")) merge(stagedTurkish, pack.tr, `${name}:tr`);
  }
  return result;
}

// Parse raw JSON so even "__proto__" reaches validation as an own property.
const files = import.meta.glob<string>("./additions/*.json", { eager: true, query: "?raw", import: "default" });
export const bundles = buildBundles(baseBundles, Object.fromEntries(
  Object.entries(files).map(([path, json]) => [path, JSON.parse(json)]),
));
