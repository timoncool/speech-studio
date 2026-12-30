import { useState, type ComponentProps } from "react";
import { useTranslation } from "react-i18next";
import { checks, packagesFor, validCandidate, validDigest } from "../../lib/componentUpdates";
import { api } from "../../lib/api";
import ComponentUpdates from "./ComponentUpdates";
import RemoveComponent from "../RemoveComponent";

import availableLanguages from "../../lib/tinyAsrPackLanguages.json";

const support = new Map<string, string[]>(Object.entries(availableLanguages));

type Props = ComponentProps<typeof ComponentUpdates> & { preferredPack?: string; initialLanguage?: string };

export default function TinyAsrLanguages(props: Props) {
  const { t, i18n } = useTranslation();
  const { status, setup, disabled, loadCap } = props;
  const [language, setLanguage] = useState(props.initialLanguage ?? "");
  const [search, setSearch] = useState("");
  const [error, setError] = useState("");
  const [savingPreference, setSavingPreference] = useState(false);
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
  const installedPacks = trusted && groups ? [...groups.entries()].flatMap(([unit, rows]) => {
    if (!unit.startsWith("tinyasr-") || !support.has(unit)) return [];
    const installed = rows.find(row => row.kind === "model" && row.family === "audio" && row.backend === "cpu"
      && row.installedReleaseId === row.releaseId && row.selectedReleaseId === row.releaseId
      && !row.damaged && !row.restartRequired && row.dependencies.length === 2
      // Active package receipts cover both dependencies; neither has a standalone row.
      && ["tinyasr-engine", "tinyasr-silero"].every(id => row.dependencies.some(dep =>
        dep.unitId === id && dep.variant === "cpu" && !!dep.releaseId)));
    return installed ? [{ unit, label: unit + " · " + support.get(unit)!.join(", ") }] : [];
  }) : [];
  const preferredPack = props.preferredPack || "auto";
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
  const filtered = language || query;
  const view = groups && "packages" in status ? {
    ...status, packages: filtered ? visible.filter(row => matches.has(row.unitId)) : visible,
  } : status;
  const field = "min-w-0 flex-1 basis-40 rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] px-2 py-1 focus-visible:outline-[var(--color-accent)]";
  return <>
    <section tabIndex={-1} data-model="tinyasr" data-settings-part="tinyasr" className="mb-2 space-y-2 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-3 text-xs focus-visible:outline-[var(--color-accent)]">
      <h3 className="font-semibold">{t("tinyAsrLanguages.title")}</h3>
      {!codes.size && <p role="status" className="text-[var(--color-muted)]">{t("tinyAsrLanguages.unavailable")}</p>}
      <label className="flex min-w-0 flex-wrap items-center gap-2">
        <span>{t("tinyAsrLanguages.preference")}</span>
        <select className={field} aria-label={t("tinyAsrLanguages.preference")} value={preferredPack}
          disabled={disabled || savingPreference} onChange={event => { void setPreferredPack(event.target.value); }}>
          <option value="auto">{t("tinyAsrLanguages.auto")}</option>
          {preferredPack !== "auto" && !installedPacks.some(pack => pack.unit === preferredPack)
            && <option value={preferredPack} disabled>{t("tinyAsrLanguages.notInstalled", { unit: preferredPack })}</option>}
          {installedPacks.map(pack => <option key={pack.unit} value={pack.unit}>{pack.label}</option>)}
        </select>
      </label>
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
