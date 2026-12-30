// Проверка полноты турецкой локализации интерфейса: tr.json, LANGS/baseBundles и ветвь tr
// в каждом пакете frontend/src/locales/additions/*.json. Никаких заглушек и fallback.
import { readFileSync, readdirSync, existsSync } from "node:fs";

const LOCALES = "frontend/src/locales";
const ADDITIONS = LOCALES + "/additions";
const LANGS = ["en", "ru", "zh", "es", "pt", "fr", "tr"];

function leaves(value, prefix, out) {
  if (typeof value === "string") { out.push(prefix + "=s"); return; }
  if (Array.isArray(value)) {
    out.push(prefix + "[]");
    value.forEach((item, index) => leaves(item, prefix + "[" + index + "]", out));
    return;
  }
  if (value && typeof value === "object") {
    for (const key of Object.keys(value)) leaves(value[key], prefix ? prefix + "." + key : key, out);
    return;
  }
  out.push(prefix + "=?" + typeof value);
}
const shape = value => { const out = []; leaves(value, "", out); return out; };

const problems = [];

if (!existsSync(LOCALES + "/tr.json")) problems.push("missing frontend/src/locales/tr.json");
else {
  const en = JSON.parse(readFileSync(LOCALES + "/en.json", "utf8"));
  const tr = JSON.parse(readFileSync(LOCALES + "/tr.json", "utf8"));
  const a = shape(en), b = shape(tr);
  const missing = a.filter(x => !b.includes(x));
  const extra = b.filter(x => !a.includes(x));
  if (missing.length) problems.push("tr.json: missing " + missing.length + " keys, e.g. " + missing.slice(0, 5).join(", "));
  if (extra.length) problems.push("tr.json: unexpected " + extra.length + " keys, e.g. " + extra.slice(0, 5).join(", "));
  // Никаких пустых/английских копий: значение не должно совпадать с en для не-технических ключей.
  const collect = (value, prefix, out) => {
    if (typeof value === "string") out.push([prefix, value]);
    else if (Array.isArray(value)) value.forEach((item, index) => collect(item, prefix + "[" + index + "]", out));
    else if (value && typeof value === "object") for (const key of Object.keys(value)) collect(value[key], prefix ? prefix + "." + key : key, out);
    return out;
  };
  const enLeaves = new Map(collect(en, "", []));
  const same = collect(tr, "", []).filter(([key, value]) => enLeaves.get(key) === value && /[A-Za-z]{4,}/.test(value));
  if (same.length > 0) problems.push("tr.json: " + same.length + " values identical to en (untranslated), e.g. " + same.slice(0, 5).map(([k]) => k).join(", "));
}

const additionsSrc = readFileSync(LOCALES + "/additions.ts", "utf8");
const langsLine = (additionsSrc.match(/export const LANGS\s*=\s*\[([^\]]*)\]/) || [])[1] || "";
if (!/"tr"/.test(langsLine)) problems.push("additions.ts: LANGS does not contain \"tr\"");
if (!/baseBundles\s*=\s*\{[^}]*\btr\b/.test(additionsSrc)) problems.push("additions.ts: baseBundles does not include tr");

const files = readdirSync(ADDITIONS).filter(f => f.endsWith(".json")).sort();
let withTr = 0;
const deficient = [];
for (const file of files) {
  let pack;
  try { pack = JSON.parse(readFileSync(ADDITIONS + "/" + file, "utf8")); }
  catch (error) { deficient.push(file + " (invalid json: " + error.message + ")"); continue; }
  const keys = Object.keys(pack);
  const notLangs = keys.filter(k => !LANGS.includes(k));
  const missingLangs = LANGS.filter(l => !keys.includes(l));
  if (notLangs.length) { deficient.push(file + " (unexpected: " + notLangs.join(",") + ")"); continue; }
  if (missingLangs.length) { deficient.push(file + " (missing: " + missingLangs.join(",") + ")"); continue; }
  const base = shape(pack.en);
  const bad = LANGS.filter(l => { const s = shape(pack[l]); return s.length !== base.length || s.some((x, i) => x !== base[i]); });
  if (bad.length) { deficient.push(file + " (shape differs: " + bad.join(",") + ")"); continue; }
  withTr++;
}

if (deficient.length) problems.push("additions: " + withTr + "/" + files.length + " complete, deficient " + deficient.length + ": " + deficient.slice(0, 12).join("; ") + (deficient.length > 12 ? " ..." : ""));

if (problems.length) {
  for (const p of problems) console.error("[ERROR] " + p);
  console.error("[ERROR] turkish locale incomplete: " + withTr + "/" + files.length + " packages");
  process.exit(1);
}
console.log("[OK] turkish locale complete: tr.json + " + withTr + "/" + files.length + " packages with tr");
