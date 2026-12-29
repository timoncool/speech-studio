import { useState, type ComponentProps } from "react";
import { useTranslation } from "react-i18next";
import { checks, packagesFor, validCandidate, validDigest } from "../../lib/componentUpdates";
import ComponentUpdates from "./ComponentUpdates";
import RemoveComponent from "../RemoveComponent";

// Explicit support by registry unit, not by download filename or localized label.
const support = new Map<string, string[]>([
  ["tinyasr-en-ru-uk", ["ru", "en", "uk"]],
  ["tinyasr-en-es-it-pt", ["en", "es", "it", "pt"]],
  ["tinyasr-en-fa", ["en", "fa"]],
  ["tinyasr-en-km", ["en", "km"]],
  ["tinyasr-fr-de", ["fr", "de"]],
  ["tinyasr-bg-sr-hr-bs-sl-mk", ["bg", "sr", "hr", "bs", "sl", "mk"]],
  ["tinyasr-gu-bn-pa-si-or-as", ["gu", "bn", "pa", "si", "or", "as"]],
  ["tinyasr-hi-mr-ur", ["hi", "mr", "ur"]],
  ["tinyasr-hu-fi-et", ["hu", "fi", "et"]],
  ["tinyasr-id-ms", ["id", "ms"]],
  ["tinyasr-ka-hy", ["ka", "hy"]],
  ["tinyasr-kk-ky", ["kk", "ky"]],
  ["tinyasr-lt-lv", ["lt", "lv"]],
  ["tinyasr-nl-sv-no-da-is-af", ["nl", "sv", "no", "da", "is", "af"]],
  ["tinyasr-pl-cs-sk", ["pl", "cs", "sk"]],
  ["tinyasr-ro-sq", ["ro", "sq"]],
  ["tinyasr-ta-te-kn-ml", ["ta", "te", "kn", "ml"]],
  ["tinyasr-th-lo", ["th", "lo"]],
  ["tinyasr-tr-az", ["tr", "az"]],
  ["tinyasr-tt-ba", ["tt", "ba"]],
]);
for (const code of ["am", "ar", "be", "bn", "el", "fa", "he", "ja", "ko", "ku", "mn", "my", "tg", "tk", "uz", "vi", "yue", "zh"]) {
  support.set("tinyasr-" + code, [code]);
}

export default function TinyAsrLanguages(props: ComponentProps<typeof ComponentUpdates>) {
  const { t, i18n } = useTranslation();
  const { status, setup, disabled, loadCap } = props;
  const [language, setLanguage] = useState("");
  const [search, setSearch] = useState("");
  const [error, setError] = useState("");
  const catalog = setup.catalogue;
  const groups = packagesFor(status, catalog?.digest);
  const trusted = catalog && !setup.error && !setup.catalogueErr && Number.isSafeInteger(catalog.revision)
    && validDigest(catalog.digest) && catalog.check_status && checks.includes(catalog.check_status)
    && catalog.status !== "error" && (!catalog.candidate || validCandidate(catalog.candidate));
  const names = new Intl.DisplayNames(i18n.language, { type: "language" });
  const label = (code: string) => names.of(code) + " (" + code + ")";
  const codes = new Set<string>();
  const matches = new Set<string>();
  const query = search.trim().toLocaleLowerCase(i18n.language);
  const visible = [];
  if (groups) {
    for (const [unit, rows] of groups) {
      if (!unit.startsWith("tinyasr-")) {
        visible.push(...rows);
        continue;
      }
      const languages = support.get(unit);
      if (!trusted || !languages) continue;
      const variants = rows.filter(row => row.kind === "model" && row.family === "audio" && row.backend === "cpu"
        && ["tinyasr-engine", "tinyasr-silero"].every(id => row.dependencies.some(dep => dep.unitId === id)));
      if (!variants.length) continue;
      languages.forEach(code => codes.add(code));
      if (language && !languages.includes(language)) continue;
      if (query && !unit.includes(query) && !languages.some(code => label(code).toLocaleLowerCase(i18n.language).includes(query))) continue;
      matches.add(unit);
      visible.push(...variants);
    }
  }
  const rank = (code: string) => code === "ru" ? 0 : code === "en" ? 1 : 2;
  const sorted = [...codes].sort((a, b) => rank(a) - rank(b) || label(a).localeCompare(label(b), i18n.language));
  const filtered = language || query;
  const view = groups && "packages" in status ? {
    ...status, packages: filtered ? visible.filter(row => matches.has(row.unitId)) : visible,
  } : status;
  const field = "min-w-0 flex-1 basis-40 rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] px-2 py-1 focus-visible:outline-[var(--color-accent)]";
  return <>
    <section data-model="tinyasr" className="mb-2 space-y-2 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-3 text-xs">
      <h3 className="font-semibold">{t("tinyAsrLanguages.title")}</h3>
      {!codes.size && <p role="status" className="text-[var(--color-muted)]">{t("tinyAsrLanguages.unavailable")}</p>}
      {(codes.size > 0 || filtered) && <>
        <div className="flex flex-wrap gap-2">
          <input type="search" className={field} aria-label={t("tinyAsrLanguages.search")} placeholder={t("tinyAsrLanguages.search")}
            value={search} onChange={e => { setSearch(e.target.value); setLanguage(""); }} />
          <select className={field} aria-label={t("tinyAsrLanguages.title")} value={language}
            onChange={e => { setLanguage(e.target.value); setSearch(""); }}>
            <option value="">{t("tinyAsrLanguages.all")}</option>
            {language && !codes.has(language) && <option disabled value={language}>{label(language)}</option>}
            {sorted.map(code => <option key={code} value={code}>{label(code)}</option>)}
          </select>
        </div>
        {filtered && !!codes.size && !matches.size && <p role="status">{t("tinyAsrLanguages.empty")}</p>}
        {filtered && !!matches.size && <p className="text-[var(--color-muted)]">{t("tinyAsrLanguages.shared")}</p>}
        {filtered && [...matches].map(unit => {
          const component = status.components.find(c => c.id === unit);
          const languages = support.get(unit)!;
          return <div key={unit} className="flex flex-wrap items-center gap-2 wrap-anywhere">
            <span>{unit} · {languages.map(label).join(", ")}</span>
            {component && <RemoveComponent c={component}
              disabled={disabled || setup.downloading || !!setup.catalogueBusy || !!groups?.get(unit)?.some(row => row.busy)}
              onDone={next => { setup.adopt(next); void loadCap(); }} onError={setError} />}
          </div>;
        })}
      </>}
      {error && <p role="alert" className="text-[var(--color-bad)]">{error}</p>}
    </section>
    <ComponentUpdates {...props} status={view} selection={JSON.stringify([props.selection, language, search])}
      setup={view === status ? setup : { ...setup, settlePackage: (_, result) => setup.settlePackage(status, result) }} />
  </>;
}
