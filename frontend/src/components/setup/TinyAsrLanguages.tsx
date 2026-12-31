import { useRef, useState, type ComponentProps } from "react";
import { useTranslation } from "react-i18next";
import { checks, matchesTarget, packagesFor, validCandidate, validDigest } from "../../lib/componentUpdates";
import { api } from "../../lib/api";
import { fmtBytes } from "../../lib/format";
import ComponentUpdates from "./ComponentUpdates";
import RemoveComponent from "../RemoveComponent";

import availableLanguages from "../../lib/tinyAsrPackLanguages.json";

const support = new Map<string, string[]>(Object.entries(availableLanguages));

type Props = ComponentProps<typeof ComponentUpdates> & { preferredPack?: string; initialLanguage?: string; dictationLanguage?: string };

export default function TinyAsrLanguages(props: Props) {
  const { t, i18n } = useTranslation();
  const { status, setup, disabled, loadCap } = props;
  const [language, setLanguage] = useState(props.initialLanguage ?? "");
  const [browsing, setBrowsing] = useState(!!props.initialLanguage);
  const dictation = useRef<HTMLSelectElement>(null);
  const browser = useRef<HTMLDetailsElement>(null);
  const [search, setSearch] = useState("");
  const [error, setError] = useState("");
  const [savingPreference, setSavingPreference] = useState(false);
  const catalog = setup.catalogue;
  const groups = packagesFor(status, catalog?.digest);
  const trusted = catalog && !setup.error && !setup.catalogueErr && Number.isSafeInteger(catalog.revision)
    && validDigest(catalog.digest) && catalog.check_status && checks.includes(catalog.check_status)
    && catalog.status !== "error" && (!catalog.candidate || validCandidate(catalog.candidate));
  const names = new Intl.DisplayNames(i18n.language, { type: "language" });
  const label = (code: string) => {
    try { return names.of(code) + " (" + code + ")"; }
    catch (error) { if (error instanceof RangeError) return code; throw error; }
  };
  const codes = new Set<string>();
  const dictationLanguage = props.dictationLanguage || "auto";
  const inputLanguage = dictationLanguage === "auto" ? i18n.language : dictationLanguage;
  const compatible = [];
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
      const variants = rows.filter(row => row.kind === "model" && row.family === "audio" && row.backend === "any"
        && row.variant === "q4_0" && row.dependencies.length === 0);
      if (!variants.length) continue;
      languages.forEach(code => codes.add(code));
      if (languages.includes(inputLanguage)) compatible.push(...variants);
      if (language && !languages.includes(language)) continue;
      if (query && !unit.includes(query) && !languages.some(code => label(code).toLocaleLowerCase(i18n.language).includes(query))) continue;
      matches.add(unit);
      visible.push(...variants);
    }
  }
  const rank = (code: string) => code === "ru" ? 0 : code === "en" ? 1 : 2;
  const sorted = [...codes].sort((a, b) => rank(a) - rank(b) || label(a).localeCompare(label(b), i18n.language));
  const installedPacks = trusted && groups ? [...groups.entries()].flatMap(([unit, rows]) => {
    if (!unit.startsWith("tinyasr-") || !support.has(unit)) return [];
    const installed = rows.find(row => row.kind === "model" && row.family === "audio" && row.backend === "any"
      && row.variant === "q4_0" && row.dependencies.length === 0
      && row.installedReleaseId === row.releaseId && matchesTarget(row, row.selected, row.selectedReleaseId)
      && !row.damaged && !row.restartRequired);
    return installed ? [{ unit, label: unit + " · " + support.get(unit)!.join(", ") }] : [];
  }) : [];
  const preferredPack = props.preferredPack || "auto";
  const loading = !catalog && !setup.catalogueErr && !setup.error;
  const ready = installedPacks.filter(pack => support.get(pack.unit)!.includes(inputLanguage)
    && (preferredPack === "auto" || preferredPack === pack.unit));
  const showPreference = !browsing && (installedPacks.length > 1 || preferredPack !== "auto");
  const dictationCodes = preferredPack === "auto"
    ? new Set(installedPacks.flatMap(pack => support.get(pack.unit)!))
    : new Set(installedPacks.some(pack => pack.unit === preferredPack) ? support.get(preferredPack) : []);
  const sortedDictationCodes = [...dictationCodes].sort((a, b) => rank(a) - rank(b) || label(a).localeCompare(label(b), i18n.language));
  async function setPreferredPack(value: string) {
    if (disabled || savingPreference || (value !== "auto" && !installedPacks.some(pack => pack.unit === value))) return;
    setSavingPreference(true);
    setError("");
    try {
      await api.setSelection("tinyasr_pack", value);
      await loadCap();
    } catch (problem) { setError(problem instanceof Error ? problem.message : String(problem)); }
    finally { setSavingPreference(false); }
  }
  async function setDictationLanguage(value: string) {
    if (disabled || savingPreference || (value !== "auto" && !dictationCodes.has(value))) return;
    setSavingPreference(true);
    setError("");
    try {
      await api.setSelection("tinyasr_dictation_lang", value);
      await loadCap();
    } catch (problem) { setError(problem instanceof Error ? problem.message : String(problem)); }
    finally { setSavingPreference(false); }
  }
  const filtered = language || query;
  const view = groups && "packages" in status ? {
    ...status, packages: filtered ? visible.filter(row => matches.has(row.unitId)) : visible,
  } : status;
  const field = "min-w-0 flex-1 basis-40 rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] px-2 py-1 focus-visible:outline-[var(--color-accent)]";
  return (
    <section tabIndex={-1} data-model="tinyasr" data-settings-part="tinyasr" className="mb-2 space-y-2 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-3 text-xs focus-visible:outline-[var(--color-accent)]">
      <label className="flex min-w-0 flex-wrap items-center gap-2">
        <span>{t("tinyAsrLanguages.dictationLanguage")}</span>
        <select ref={dictation} className={field} aria-label={t("tinyAsrLanguages.dictationLanguage")} value={dictationLanguage}
          disabled={disabled || savingPreference} onChange={event => { void setDictationLanguage(event.target.value); }}>
          <option value="auto">{t("tinyAsrLanguages.interfaceLanguage")} · {label(i18n.language)}</option>
          {dictationLanguage !== "auto" && !dictationCodes.has(dictationLanguage)
            && <option value={dictationLanguage} disabled>{loading ? label(dictationLanguage) : t("tinyAsrLanguages.languageUnavailable", { language: label(dictationLanguage) })}</option>}
          {sortedDictationCodes.map(code => <option key={code} value={code}>{label(code)}</option>)}
        </select>
      </label>
      <label hidden={!showPreference} className={showPreference ? "flex min-w-0 flex-wrap items-center gap-2" : undefined}>
        <span>{t("tinyAsrLanguages.preference")}</span>
        <select className={field} aria-label={t("tinyAsrLanguages.preference")} value={preferredPack}
          disabled={disabled || savingPreference} onChange={event => { void setPreferredPack(event.target.value); }}>
          <option value="auto">{t("tinyAsrLanguages.auto")}</option>
          {preferredPack !== "auto" && !installedPacks.some(pack => pack.unit === preferredPack)
            && <option value={preferredPack} disabled>{loading ? preferredPack : t("tinyAsrLanguages.notInstalled", { unit: preferredPack })}</option>}
          {installedPacks.map(pack => <option key={pack.unit} value={pack.unit}>{pack.label}</option>)}
        </select>
      </label>
      <div role="status" className="wrap-anywhere">
        {label(inputLanguage)} · {loading ? t("uxlanguage.loading")
          : setup.catalogueErr?.op === "check" ? t("uxcomponents.network")
          : !codes.size ? t("tinyAsrLanguages.unavailable")
          : ready.length ? t("uxlanguage.ready", { packs: ready.map(pack => pack.unit).join(", ") })
          : !compatible.length ? t("tinyAsrLanguages.empty")
          : preferredPack !== "auto" && !dictationCodes.has(inputLanguage) ? t("uxlanguage.switchPack")
          : t("uxlanguage.need")}
        {!ready.length && compatible.map(row => <p key={row.unitId + row.releaseId}>
          {row.unitId} · {row.busy ? t("up08.busy") : row.restartRequired ? t("up08.restart")
            : row.installedReleaseId === row.releaseId && !row.damaged ? t("up08.installed") : fmtBytes(row.downloadBytes)}
        </p>)}
      </div>
      {!!compatible.length && !ready.length && (!browsing || language !== inputLanguage) && <button type="button" className="text-[var(--color-accent)] underline"
        onClick={() => {
          setLanguage(inputLanguage);
          setSearch("");
          setBrowsing(true);
          browser.current?.querySelector("summary")?.focus();
        }}>{t("uxlanguage.find", { language: label(inputLanguage) })}</button>}
      {error && <p role="alert" className="text-[var(--color-bad)]">{error}</p>}
      <details ref={browser} open={browsing} onToggle={event => setBrowsing(event.currentTarget.open)} className="space-y-2">
        <summary className="cursor-pointer">{t("uxlanguage.catalog")}</summary>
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
        <button type="button" className="text-[var(--color-accent)] underline" onClick={() => {
          setBrowsing(false);
          setSearch("");
          setLanguage("");
          dictation.current?.focus();
        }}>{t("uxlanguage.back")}</button>
        <ComponentUpdates {...props} status={view} selection={JSON.stringify([props.selection, language, search, browsing])}
          setup={view === status ? setup : { ...setup, settlePackage: (_, result) => setup.settlePackage(status, result) }} />
      </details>
    </section>
  );
}
