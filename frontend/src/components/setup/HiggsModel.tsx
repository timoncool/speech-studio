import { useState } from "react";
import { useTranslation } from "react-i18next";
import Hint from "../Hint";

/** A Higgs model with its LoRA merged offline; the engine cannot merge an adapter at run time. */
export default function HiggsModel({ path, saving = false, onSave, onClear }: {
  saving?: boolean;
  path: string;
  onSave: (path: string) => void | Promise<unknown>;
  onClear: () => void | Promise<unknown>;
}) {
  const { t } = useTranslation();
  const chosen = path && path !== "none" ? path : "";
  const [draft, setDraft] = useState(chosen);
  const [error, setError] = useState("");

  const apply = async () => {
    const value = draft.trim();
    if (!value || saving) return;
    setError("");
    try {
      await onSave(value);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const clear = async () => {
    setError("");
    try {
      await onClear();
      setDraft("");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  };

  return (
    <div className="px-2.5 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)] space-y-1.5">
      <div className="text-[12px] font-medium truncate">{t("settings.higgsModel")} <Hint text={t("settings.higgsModelHint")} /></div>
      <div className="flex items-center gap-1.5">
        <input disabled={saving} aria-label={t("settings.higgsModel")} value={draft} onChange={(e) => setDraft(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") void apply(); }}
          placeholder={t("settings.higgsModelPlaceholder")} spellCheck={false}
          className="min-w-0 flex-1 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[11px] mono focus:border-[var(--color-accent)] focus:outline-none" />
        <button onClick={() => void apply()} disabled={saving || !draft.trim()}
          className="shrink-0 px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] hover:border-[var(--color-accent)] disabled:opacity-40">
          {t("settings.higgsModelApply")}
        </button>
        {chosen && <button disabled={saving} onClick={() => void clear()}
          className="shrink-0 px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] hover:border-[var(--color-accent)]">{t("settings.higgsModelClear")}</button>}
      </div>
      {error && <div role="alert" className="text-[11px] text-[var(--color-warn)] break-words">{error}</div>}
    </div>
  );
}
