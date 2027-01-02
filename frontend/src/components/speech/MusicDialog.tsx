import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ExternalLink, Loader2, Music, RefreshCw, X } from "lucide-react";
import { speechApi, type MusicStudio, type Track } from "../../lib/speech";
import { followJob } from "../../lib/followJob";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import FormFields from "../cloud/FormFields";
import Hint from "../Hint";
import { umsDesktop, type UmsCommand } from "../../lib/umsDesktop";

type Phase = "checking" | "ready" | "found" | "missing" | "starting" | "unavailable" | "timeout";

export default function MusicDialog({ pid, tracks, flush, onClose, onDone }: {
  pid: string;
  tracks: { id: string; name: Track["name"] }[];
  flush: () => Promise<unknown>;
  onClose: () => void;
  onDone: () => void;
}) {
  const { t } = useTranslation();
  const [chosen, setChosen] = useState<MusicStudio>();
  const [phase, setPhase] = useState<Phase>("checking");
  const [request, setRequest] = useState<{ command: UmsCommand }>({ command: "ums_status" });
  const [values, setValues] = useState<Record<string, unknown>>({});
  const [track, setTrack] = useState<string>("");
  const [at, setAt] = useState<string>("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const check = (command: UmsCommand) => {
    setError(null);
    setPhase(command === "ums_open" ? "starting" : "checking");
    setRequest({ command });
  };
  useEscapeLayer(() => { if (!busy) onClose(); });
  useEffect(() => {
    let alive = true;
    let retry: number | undefined;
    let deadline: number | undefined;
    const stop = () => {
      alive = false;
      window.clearTimeout(retry);
      window.clearTimeout(deadline);
    };
    const waitForStartup = () => {
      setPhase("starting");
      deadline = window.setTimeout(() => {
        stop();
        setPhase("timeout");
      }, 30000);
    };
    const probe = async () => {
      const { studios } = await speechApi.musicStudios();
      return studios.find(s => s.id === "yue2-studio");
    };
    const run = async () => {
      const { command } = request;
      if (command === "ums_open") waitForStartup();
      // A live form never has to wait for desktop discovery.
      const desktop = umsDesktop(command).catch((cause: unknown) => ({ cause }));
      let studio = command === "ums_status" ? await probe() : undefined;
      if (!alive) return;
      if (!studio?.running) {
        const state = await desktop;
        if (!alive) return;
        if (typeof state === "object") throw state.cause;
        if (state === "starting") {
          if (deadline === undefined) waitForStartup();
          do {
            await new Promise<void>(resolve => { retry = window.setTimeout(resolve, 1000); });
            if (!alive) return;
            studio = await probe();
            if (!alive) return;
          } while (!studio?.running);
        } else if (command !== "ums_status") {
          setPhase(state === "cancelled" ? (command === "ums_pick" ? "missing" : "found") : state);
          stop();
          return;
        } else if (studio && studio.running === false) {
          setChosen(studio);
          setPhase(state === "cancelled" ? "unavailable" : state);
          stop();
          return;
        }
      }
      if (studio?.running === true && Array.isArray(studio.fields)) {
        setChosen(studio);
        setPhase("ready");
      } else {
        setPhase("unavailable");
      }
      stop();
    };
    void run().catch((cause: unknown) => {
      if (!alive) return;
      stop();
      setPhase("unavailable");
      setError(errorText(cause));
    });
    return stop;
  }, [request]);
  const make = async () => {
    if (!chosen?.running || phase !== "ready" || busy) return;
    setBusy(true);
    setError(null);
    try {
      await flush();
      const { job_id } = await speechApi.trackMusic(pid, { studio: chosen.id, values, track: track || null, at: at === "" ? null : Number(at) });
      await followJob(job_id, "music");
      onDone();
    } catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  const box = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";
  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--scrim)]" role="dialog" aria-modal="true" aria-label={t("tracks.musicTitle")}>
      <div className="w-[440px] max-w-[calc(100vw-32px)] max-h-[calc(100vh-48px)] overflow-y-auto rounded-xl border border-[var(--color-border)] bg-[var(--color-surface)] p-4 space-y-3">
        <div className="flex items-center gap-2">
          <Music size={15} className="text-[var(--color-accent)]" />
          <h2 className="text-[14px] font-semibold">{t("tracks.musicTitle")}</h2>
          <button onClick={() => check("ums_status")} disabled={busy || phase === "starting" || (phase === "checking" && request.command === "ums_pick")} className="ml-auto p-1 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("tracks.refresh"))}><RefreshCw size={13} /></button>
          <button onClick={onClose} disabled={busy} className="p-1 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={14} /></button>
        </div>
        {phase !== "ready" && <div className="flex flex-wrap items-center gap-3 text-[13px]">
          {(phase === "checking" || phase === "starting") && <p role="status" className="flex items-center gap-2">
            <Loader2 size={14} className="animate-spin" />
            {phase === "starting" ? t("uxumsui.starting") : t("uxumsui.checking")}
          </p>}
          {(phase === "found" || phase === "missing") && <>
            <button className="rounded-lg px-3 py-2 bg-[var(--color-accent)] text-[var(--color-on-accent)]"
              onClick={() => check(phase === "found" ? "ums_open" : "ums_pick")}>
              {phase === "found" ? t("uxumsui.open") : t("uxumsui.pick")}
            </button>
            {phase === "missing" && chosen?.page && <a href={chosen.page} target="_blank" rel="noreferrer"
              className="inline-flex items-center gap-1.5 text-[var(--color-accent)] underline">
              {t("uxumsui.install")}<ExternalLink size={12} aria-hidden />
            </a>}
          </>}
          {(phase === "timeout" || phase === "unavailable") && <>
            <p role="status">{phase === "timeout" ? t("uxumsui.timeout") : t("uxumsui.unavailable")}</p>
            <button className="text-[var(--color-accent)] underline" onClick={() => check("ums_status")}>{t("tracks.refresh")}</button>
          </>}
        </div>}
        {chosen?.running && (
          <div className="space-y-2 break-words">
            <FormFields fields={chosen.fields} values={values} onChange={setValues} />
            <label className="block space-y-0.5 text-[11px] text-[var(--color-muted)]">
              <span>{t("tracks.where")} <Hint text={t("hint.musicWhere")} /></span>
              <select value={track} onChange={(e) => setTrack(e.target.value)} className={box}>
                <option value="">{t("tracks.newTrack")}</option>
                {tracks.map((tr) => <option key={tr.id} value={tr.id}>{tr.name}</option>)}
              </select>
            </label>
            <label className="block space-y-0.5 text-[11px] text-[var(--color-muted)]">
              <span>{t("tracks.at")} <Hint text={t("hint.musicAt")} /></span>
              <input type="number" min={0} step={0.1} value={at} placeholder={t("tracks.atEnd")} onChange={(e) => setAt(e.target.value)} className={box} />
            </label>
          </div>
        )}
        {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
        {chosen?.running && <div className="flex justify-end">
          <button onClick={make} disabled={phase !== "ready" || busy} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
            {busy ? <Loader2 size={14} className="animate-spin" /> : <Music size={14} />}{t("tracks.make")}
          </button>
        </div>}
      </div>
    </div>
  );
}
