import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Copy, Download, FileAudio, Loader2, Sparkles, X } from "lucide-react";
import { ApiError, apiFetch, BASE, coded, snapshotRev } from "../../lib/api";
import { listenApi, MEDIA, newSpeaker, prepare, type Start } from "../../lib/listen";
import { followJob } from "../../lib/followJob";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { StartProfile } from "./WatchFolder";
import { useListeningRoutes } from "./engines";

export default function QuickListen({ start, onOpen, onClose }: { start: Start; onOpen: (pid: string) => void; onClose: () => void }) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [config, setConfig] = useState(start);
  const routes = useListeningRoutes(config);
  const dialog = useRef<HTMLDivElement>(null);
  const [error, setError] = useState<string | null>(null);
  const [made, setMade] = useState<{ file: File; text: string; config: Start } | null>(null);
  const pending = useRef(false);
  const uploaded = useRef<Awaited<ReturnType<typeof listenApi.upload>> | null>(null);
  const [copied, setCopied] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  useEscapeLayer(() => { if (!busy) onClose(); }, true, true, dialog);
  useLayoutEffect(() => {
    // Let StrictMode replay the dialog source registration before moving focus.
    queueMicrotask(() => close.current?.focus());
  }, []);
  const run = async (f: File) => {
    if (pending.current || routes.invalid || routes.unsupportedLanguage) return;
    pending.current = true;
    uploaded.current = null;
    setBusy(true);
    setError(null);
    setMade(null);
    setCopied(false);
    try {
      const body = new FormData();
      body.append("settings", JSON.stringify({ engine: config.engine, lang: config.lang, profiles: config.profiles }));
      body.append("file", f, f.name);
      const { job_id } = await apiFetch(`${BASE}/listen/quick/text`, { method: "POST", body }).then(coded<{ job_id: string }>);
      if (typeof job_id !== "string" || !job_id) throw new Error(t("r34quickasr.invalid"));
      const result = await followJob(job_id, "analyze");
      if (!result || typeof result !== "object" || !("text" in result) || typeof result.text !== "string") {
        throw new Error(t("r34quickasr.invalid"));
      }
      setMade({ file: f, text: result.text, config });
    } catch (e) { setError(errorText(e)); } finally {
      pending.current = false;
      setBusy(false);
    }
  };
  const openEditor = async () => {
    if (!made || pending.current) return;
    pending.current = true;
    setBusy(true);
    setError(null);
    try {
      uploaded.current ??= await listenApi.upload(made.file);
      const { pid, project } = uploaded.current;
      await prepare(pid, project, made.config);
      if (made.text.trim()) {
        const fresh = await listenApi.get(pid);
        const revision = snapshotRev(fresh);
        if (revision === undefined) throw new ApiError("invalid_revision", "x-project-rev");
        if (fresh.made || fresh.lines.length) throw new ApiError("project_changed", pid);
        const [speaker, name] = newSpeaker(fresh.speakers, n => t("listen.speakerN", { n }));
        // The quick result has no word boundaries or speaker attribution.
        await listenApi.put(pid, {
          ...fresh,
          speakers: { ...fresh.speakers, [speaker]: name },
          lines: [{
            id: "l1", start: 0, end: fresh.duration, speaker, text: made.text, words: [],
            timing: "none", approx: true, flag: null, evidence: null, hidden: false,
          }],
        }, revision);
      }
      onOpen(pid);
    } catch (e) { setError(errorText(e)); } finally {
      pending.current = false;
      setBusy(false);
    }
  };
  const download = () => {
    if (!made) return;
    try {
      const link = document.createElement("a");
      link.download = made.file.name.replace(/\.[^.]+$/, "") + ".txt";
      const url = URL.createObjectURL(new Blob([made.text], { type: "text/plain;charset=utf-8" }));
      try {
        link.href = url;
        link.click();
      } finally {
        window.setTimeout(() => URL.revokeObjectURL(url), 1000);
      }
    } catch (e) { setError(errorText(e)); }
  };
  const copy = async () => {
    if (!made) return;
    try { await navigator.clipboard.writeText(made.text); setCopied(true); } catch (e) { setError(errorText(e)); }
  };
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={() => { if (!busy) onClose(); }}>
      <div ref={dialog} role="dialog" aria-modal="true" aria-label={t("listen.quickTitle")} onClick={(e) => e.stopPropagation()} className="w-[min(94vw,620px)] max-h-[90vh] overflow-y-auto flex flex-col rounded-xl glass-panel anim-pop p-5 gap-3">
        <div className="flex items-center justify-between">
          <h2 className="font-semibold flex items-center gap-2"><Sparkles size={16} className="text-[var(--color-accent)]" />{t("listen.quickTitle")}</h2>
          <button ref={close} onClick={onClose} disabled={busy} className="text-[var(--color-muted)] hover:text-[var(--color-text)] focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-30" {...named(t("a11y.close"))}><X size={16} /></button>
        </div>
        <p id="quick-output" className="text-[12px] text-[var(--color-muted)]">{t("r34quickasr.output")}</p>
        <div className="[&_fieldset>fieldset:has([role=alert],[role=status].text-warn)]:block!">
          <StartProfile value={config} routes={routes} onChange={setConfig} disabled={busy} />
        </div>
        <div className="flex items-center gap-2">
          <button aria-label={`${t("listen.quickPick")} — ${t("r34quickasr.text")}`} aria-describedby="quick-output" onClick={() => input.current?.click()} disabled={busy || routes.invalid || routes.unsupportedLanguage} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
            {busy ? <Loader2 size={14} className="animate-spin" /> : <FileAudio size={14} />}{t("listen.quickPick")}
          </button>
          <input ref={input} type="file" accept={MEDIA} hidden onChange={(e) => { const f = e.target.files?.[0]; e.target.value = ""; if (f) void run(f); }} />
          {made && <button disabled={busy} onClick={() => void openEditor()} className="text-[12px] text-[var(--color-muted)] hover:text-[var(--color-text)] underline disabled:opacity-40">{t("listen.quickOpen")}</button>}
        </div>
        {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
        {made && (
          <>
            <pre className="flex-1 min-h-24 max-h-80 overflow-auto rounded-md bg-[var(--color-surface-2)] border border-[var(--color-border)] p-2 text-[12px] whitespace-pre-wrap">{made.text}</pre>
            <div className="flex flex-wrap items-center gap-2">
              <button onClick={download} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold"><Download size={13} />{t("r34quickasr.download")}</button>
              <button onClick={() => void copy()} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)]"><Copy size={13} />{copied ? t("listen.copied") : t("listen.copy")}</button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
