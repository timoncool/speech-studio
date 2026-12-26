import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, FolderOpen, Loader2, Save } from "lucide-react";
import { speechApi } from "../../lib/speech";
import { errorText } from "../../lib/voices";
import ShareMenu from "../ShareMenu";

type FileActionsProps = { pid: string; file: string; label?: string; primary?: boolean };
type DesktopAction = "save" | "reveal";

export default function FileActions(props: FileActionsProps) {
  return <ExportActions key={JSON.stringify([props.pid, props.file])} {...props} />;
}

function ExportActions({ pid, file, label, primary = false }: FileActionsProps) {
  const { t } = useTranslation();
  const [saved, setSaved] = useState<string | null>(null);
  const [desktop, setDesktop] = useState<{ action: DesktopAction; error?: string } | null>(null);
  const pending = useRef(new Set<DesktopAction>());
  const [busy, setBusy] = useState<ReadonlySet<DesktopAction>>(new Set());
  useLayoutEffect(() => {
    const actions = pending.current;
    return () => actions.clear();
  }, []);
  const run = async (action: DesktopAction) => {
    const actions = pending.current;
    if (actions.has(action)) return;
    actions.add(action);
    setBusy(new Set(actions));
    setDesktop({ action });
    try {
      if (action === "save") {
        setSaved(null);
        const { path } = await speechApi.saveExportAs(pid, file);
        if (actions.has(action)) setSaved(path);
      } else {
        await speechApi.revealExport(pid, file);
      }
    } catch (e) {
      if (actions.has(action)) {
        const error = errorText(e);
        setDesktop((current) => current?.action === action ? { action, error } : current);
      }
    } finally {
      if (actions.delete(action)) setBusy(new Set(actions));
    }
  };
  const readFile = async () => {
    const response = await fetch(speechApi.exportUrl(pid, file));
    if (!response.ok) throw new Error(`${response.status} ${response.statusText}`);
    const blob = await response.blob();
    return new File([blob], file, { type: blob.type });
  };
  const btn = primary
    ? "inline-flex min-w-0 items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold disabled:opacity-40"
    : "inline-flex min-w-0 items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";
  return (
    <div className="flex items-center gap-1.5 min-w-0">
      <button onClick={() => void run("save")} disabled={busy.has("save")} className={btn} title={file}>
        {busy.has("save") ? <Loader2 size={13} className="shrink-0 animate-spin" /> : saved ? <Check size={13} className="shrink-0" /> : <Save size={13} className="shrink-0" />}<span className="truncate">{label ?? t("files.saveAs", { file })}</span>
      </button>
      <button onClick={() => void run("reveal")} disabled={busy.has("reveal")} className="shrink-0 p-1.5 rounded-lg border border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-40" title={t("files.reveal")} aria-label={t("files.reveal")}><FolderOpen size={13} /></button>
      <ShareMenu title={file} file={readFile} onAction={() => setDesktop(null)} showNote={!desktop} />
      {saved && <span className="text-[11px] text-[var(--color-muted)] truncate max-w-[24ch]" title={saved}>{t("files.savedTo", { path: saved })}</span>}
      {desktop?.error && <span role="alert" className="text-[11px] text-[var(--color-warn)]">{desktop.error}</span>}
    </div>
  );
}
