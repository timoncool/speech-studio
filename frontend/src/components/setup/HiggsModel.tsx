import { useId, useLayoutEffect, useRef, useState } from "react";
import { FolderOpen, LoaderCircle, Undo2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { api, slot, type Capabilities, type Selection } from "../../lib/api";
import { refreshEngines } from "../../lib/engines";
import { errorText } from "../../lib/voices";

type Props = {
  capabilities: Capabilities | null;
  loadError: string | null;
  onReload: () => void;
  onConfirmed: (selection: Selection) => void;
};

export default function HiggsModel({ capabilities, loadError, onReload, onConfirmed }: Props) {
  const { t } = useTranslation();
  const inputId = useId();
  const path = slot(capabilities?.selection, "higgs_model");
  const saved = path && path !== "none" ? path : "";
  const problem = slot(capabilities?.selection, "higgs_model_error");
  const [draft, setDraft] = useState<string | null>(null);
  const value = draft ?? saved;
  const [error, setError] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<boolean | null>(null);
  const visible = !!(problem || error || loadError) || (expanded ?? !!(saved || draft));
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const mounted = useRef(false);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  const describeError = (message: string) => {
    const http = /^(\d{3})\s+(\{.*)$/s.exec(message);
    if (!http) return message;
    const reason = `${t("downloads.errHttp")} (${http[1]})`;
    try {
      const body: unknown = JSON.parse(http[2]);
      if (body && typeof body === "object" && "detail" in body && typeof body.detail === "string" && body.detail.trim()) {
        return `${reason}: ${body.detail}`;
      }
    } catch {
      return reason;
    }
    return reason;
  };

  const run = async (action: "pick" | "apply" | "clear") => {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setError(null);
    try {
      if (action === "pick") {
        const { dir } = await api.pickFolder();
        if (mounted.current && dir !== null) setDraft(dir);
        return;
      }
      const selection = await api.setSelection("higgs_model", action === "clear" ? "none" : value.trim());
      refreshEngines();
      if (!mounted.current) return;
      onConfirmed(selection);
      setExpanded(null);
      setDraft(null);
    } catch (e) {
      if (!mounted.current) return;
      const message = describeError(errorText(e));
      setError(action === "pick" ? message : t("prefs.saveFailed", { error: message }));
    } finally {
      pending.current = false;
      if (mounted.current) setBusy(false);
    }
  };

  const button = "inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] hover:border-[var(--color-accent)] disabled:opacity-40";
  return (
    <div data-settings-part="higgs_model" aria-busy={busy}
      className="px-2.5 py-2 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] space-y-1.5 text-[12px]">
      <button type="button" className="flex min-h-9 w-full items-center gap-2 text-left"
        aria-expanded={visible} aria-controls={inputId + "-local"} disabled={busy}
        onClick={() => {
          setExpanded(!visible);
        }}>
        <FolderOpen size={15} className="shrink-0 text-[var(--color-accent)]" />
        <span className="font-medium">{t("settings.higgsModel")}</span>
        {capabilities && <span className="ml-auto truncate text-[var(--color-muted)]" title={saved}>
          {saved ? t("liveChoice.computer") + " · " + saved.split(/[\\/]/).filter(Boolean).at(-1) : t("liveChoice.catalog")}
        </span>}
      </button>
      <div id={inputId + "-local"} hidden={!visible} className="space-y-1.5">
      <label htmlFor={inputId} className="font-medium">{t("settings.higgsModel")}</label>
      <p id={`${inputId}-hint`} className="text-[11px] text-[var(--color-muted)]">{t("settings.higgsModelHint")}</p>
      {capabilities ? (
        <div className="text-[11px] wrap-anywhere">
          {t("settings.higgsModelSaved")} <output className="mono">{saved || t("listen.watchNoFolder")}</output>
        </div>
      ) : !loadError && <LoaderCircle size={14} className="animate-spin" />}
      {problem && <div role="alert" className="text-[11px] text-[var(--color-bad)] wrap-anywhere">{problem}</div>}
      {loadError && (
        <div role="alert" className="flex items-center gap-2 text-[11px] text-[var(--color-bad)] wrap-anywhere">
          {t("prefs.loadFailed", { error: describeError(loadError) })}
          <button type="button" className={button} disabled={busy} onClick={onReload}>{t("url.retry")}</button>
        </div>
      )}
      <input id={inputId} type="text" aria-describedby={`${inputId}-hint`} value={value} disabled={busy}
        onChange={(e) => { setDraft(e.target.value); setError(null); }}
        className="w-full px-2 py-1 mono rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] focus:outline-none focus:border-[var(--color-accent)] disabled:opacity-40" />
      <div className="flex items-center flex-wrap gap-1.5">
        <button type="button" className={button} disabled={busy} onClick={() => run("pick")}>
          <FolderOpen size={12} />{t("listen.watchPick")}
        </button>
        <button type="button" className={`${button} text-[var(--color-accent-2)]`}
          disabled={busy || !capabilities || !value.trim() || value.trim() === "none"} onClick={() => run("apply")}>
          {t("settings.higgsModelApply")}
        </button>
        <button type="button" className={button} disabled={busy || !saved} onClick={() => run("clear")}>
          <Undo2 size={12} />{t("settings.higgsModelClear")}
        </button>
        {busy && <LoaderCircle size={14} className="animate-spin" />}
      </div>
      {error && <div role="alert" className="text-[11px] text-[var(--color-bad)] wrap-anywhere">{error}</div>}
      </div>
    </div>
  );
}
