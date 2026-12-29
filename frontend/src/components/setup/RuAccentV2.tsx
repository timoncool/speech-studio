import { useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type Selection, type SetupComponent } from "../../lib/api";

export default function RuAccentV2({ selection, components, disabled, reload }: {
  selection?: Selection;
  components: Pick<SetupComponent, "id" | "installed" | "size">[];
  disabled: boolean;
  reload: () => Promise<void>;
}) {
  const { t, i18n } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const version = selection?.ruaccent_version === undefined ? "v1" : selection.ruaccent_version;
  const dictionary = selection?.ruaccent_dictionary === undefined ? "0" : selection.ruaccent_dictionary;
  const valid = version === "v1" || version === "v2";
  const installed = (id: string) => components.some(c => c.id === id && c.installed);
  const ready = ["ruaccent2-small", "ruaccent2-stress-small", "ruaccent2-patch"].every(installed);
  const hasDictionary = installed("ruaccent2-dictionary");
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
    <fieldset disabled={disabled || busy} className="min-w-0 space-y-2 text-xs p-2 rounded-lg border border-[var(--color-border)]">
      <legend>{t("ru2.title")}</legend>
      <label className="flex flex-wrap items-center gap-2">{t("ru2.version")}
        <select className="min-w-0 max-w-full bg-[var(--color-surface)] rounded border border-[var(--color-border)] p-1"
          value={valid ? version : ""} onChange={event => void save("ruaccent_version", event.target.value)}>
          {!valid && <option value="" disabled>{t("ru2.invalid")}</option>}
          <option value="v1">{t("ru2.legacy")}</option>
          {(["small", "medium", "large"] as const).map(size => {
            const parts = [size, size === "large" ? "stress-big" : "stress-small", "patch"]
              .map(part => components.find(c => c.id === "ruaccent2-" + part));
            const total = parts.every(part => part !== undefined)
              ? t("ru2.bytes", { size: parts.reduce((sum, part) => sum + part.size, 0).toLocaleString(i18n.language) }) : null;
            return <option key={size} value={size === "small" ? "v2" : size} disabled={size !== "small" || !ready}>
              {t(`ru2.${size}`)}{total && ` · ${total}`}{size !== "small" && ` · ${t("ru2.unavailable")}`}
            </option>;
          })}
        </select>
      </label>
      {!ready && <p role="status">{t("ru2.install")}</p>}
      <label className="flex items-center gap-2">
        <input type="checkbox" checked={dictionary === "1"}
          disabled={version !== "v2" || (!hasDictionary && dictionary === "0")}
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
