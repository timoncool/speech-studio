import { useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type Selection, type SetupComponent } from "../../lib/api";

export default function RuAccentV2({ selection, components, disabled, reload, download, canDownload }: {
  selection?: Selection;
  components: Pick<SetupComponent, "id" | "installed" | "size">[];
  disabled: boolean;
  reload: () => Promise<void>;
  download?: (button: HTMLButtonElement, ids: string[]) => void;
  canDownload?: (id: string) => boolean;
}) {
  const { t, i18n } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const installed = (id: string) => components.some(c => c.id === id && c.installed);
  const packages = (["small", "medium", "large"] as const).map(size => {
    const ids = [size, size === "large" ? "stress-big" : "stress-small", "patch"].map(part => "ruaccent2-" + part);
    const parts = ids.map(id => components.find(c => c.id === id));
    const total = parts.every(part => part !== undefined)
      ? t("ru2.bytes", { size: parts.reduce((sum, part) => sum + part.size, 0).toLocaleString(i18n.language) }) : null;
    return { size, total, missing: ids.filter(id => !installed(id)) };
  });
  const ready = [...packages].reverse().find(p=>!p.missing.length);
  const hasDictionary = installed("ruaccent2-dictionary");
  const version = selection?.ruaccent_version === undefined ? (!ready?"v1":ready.size==="small"?"v2":ready.size) : String(selection.ruaccent_version);
  const dictionary = selection?.ruaccent_dictionary ?? (!selection?.ruaccent_version && ready && hasDictionary?"1":"0");
  const valid = ["v1","v2","medium","large"].includes(version);
  const save = async (key: string, value: string) => {
    setBusy(true);
    setError(null);
    try {
      await api.setSelection(key, value);
      await reload();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };
  return (
    <fieldset data-model="ruaccent2" data-settings-part="ruaccent2" disabled={disabled || busy} className="min-w-0 space-y-2 text-xs p-2 rounded-lg border border-[var(--color-border)]">
      <legend>{t("ru2.title")}</legend>
      <p>{t("ru2a.shared")}</p>
      <label className="flex flex-wrap items-center gap-2">{t("ru2.version")}
        <select className="min-w-0 max-w-full bg-[var(--color-surface)] rounded border border-[var(--color-border)] p-1"
          value={valid ? version : ""} onChange={event => void save("ruaccent_version", event.target.value)}>
          {!valid && <option value="" disabled>{t("ru2.invalid")}</option>}
          <option value="v1">{t("ru2.legacy")}</option>
          {packages.map(({ size, total, missing }) => {
            return <option key={size} value={size === "small" ? "v2" : size} disabled={missing.length>0}>
              {t(`ru2.${size}`)}{total && ` · ${total}`}{size !== "small" && ` · ${t("ru2a.downloadOnly")}`}
            </option>;
          })}
        </select>
      </label>
      {!ready && <p role="status">{t("ru2.install")}</p>}
      {download && canDownload && packages.map(({ size, total, missing }) => (
        <div key={size} className="flex flex-wrap items-center gap-2">
          <span>{t(`ru2.${size}`)} · {total ?? t("ru2.unavailable")}</span>
          {missing.length === 0 ? <span>{t("setup.installed")}</span> : (
            <button type="button" className="underline disabled:opacity-50"
              disabled={!total || !missing.every(canDownload)}
              aria-label={t("setup.downloadOne") + ": " + t(`ru2.${size}`)}
              onClick={event => download(event.currentTarget, missing)}>{t("setup.downloadOne")}</button>
          )}
        </div>
      ))}
      <label className="flex items-center gap-2">
        <input type="checkbox" checked={dictionary === "1"}
          disabled={!valid || version === "v1" || (!hasDictionary && dictionary === "0")}
          onChange={event => void save("ruaccent_dictionary", event.target.checked ? "1" : "0")} />
        {t("ru2.dictionary")}{!hasDictionary && ` · ${t("settings.notInstalled")}`}
      </label>
      <label className="flex items-center gap-2 text-[var(--color-muted)]">
        <input type="checkbox" disabled />{t("ru2.prepositions")} · {t("ru2.unavailable")}
      </label>
      {(!valid || (dictionary !== "0" && dictionary !== "1")) && <p role="alert">{t("ru2.invalid")}</p>}
      {error && <p role="alert" className="text-[var(--color-bad)] break-words">{error}</p>}
    </fieldset>
  );
}
