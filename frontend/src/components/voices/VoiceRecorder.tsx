import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Mic, Square, X } from "lucide-react";
import { PERSON_ONLY, byPerson } from "../../lib/person";
import { api } from "../../lib/api";
import { askCloneTerms } from "../../lib/cloudConsent";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { errorText } from "../../lib/voices";
import { followJob } from "../../lib/followJob";

type SavedTake = Pick<Awaited<ReturnType<typeof api.recordStop>>, "name" | "level_problem" | "processing_problem">;

function releaseRecording(id: string) {
  void api.recordStop({ session_id: id, clean: false, transcribe: false }).catch(console.error);
}

/** Record a voice from a microphone: device, level, name; on stop the voice gets cleaned (if chosen) and its text recognised. */
export default function VoiceRecorder({ clean, onClose, onRecorded }: { clean: boolean; onClose: () => void; onRecorded: (name: string) => void }) {
  const { t } = useTranslation();
  const [devices, setDevices] = useState<string[] | null>(null);
  const [device, setDevice] = useState("");
  const [name, setName] = useState("");
  const [phase, setPhase] = useState<"idle" | "starting" | "recording" | "saving" | SavedTake>("idle");
  const saved = typeof phase === "object" ? phase : null;
  const live = useRef(false);
  const starting = useRef(false);
  const session = useRef<string | null>(null);
  const [level, setLevel] = useState(0);
  const [seconds, setSeconds] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const timer = useRef<number | null>(null);
  const started = useRef(0);

  useEffect(() => {
    live.current = true;
    let active = true;
    api.recordDevices().then((d) => {
      if (active && live.current) { setDevices(d.devices); setDevice(d.devices[0] ?? ""); }
    }, (e: unknown) => { if (active && live.current) { setDevices([]); setError(errorText(e)); } });
    return () => {
      active = live.current = false;
      if (timer.current !== null) {
        window.clearInterval(timer.current);
        if (session.current) releaseRecording(session.current);
      }
      session.current = null;
      timer.current = null;
    };
  }, []);

  const start = async () => {
    if (starting.current || phase !== "idle" || !live.current) return;
    starting.current = true;
    setPhase("starting");
    setError(null);
    try {
      if (!(await askCloneTerms()) || !live.current) return;
      const r = await api.recordStart(name.trim(), device || undefined);
      if (!live.current) {
        if (r.ok && r.session_id?.trim()) releaseRecording(r.session_id);
        return;
      }
      if (!r.ok) { setError(r.error ?? t("voices.recordFailed")); return; }
      if (typeof r.session_id !== "string" || !r.session_id.trim()) {
        setError(t("voices.recordUnidentified"));
        return;
      }
      session.current = r.session_id;
      setPhase("recording");
      setSeconds(0);
      started.current = Date.now();
      const interval = window.setInterval(() => {
        if (timer.current !== interval) return;
        setSeconds(Math.floor((Date.now() - started.current) / 1000));
        api.recordLevel().then((l) => {
          if (timer.current === interval) setLevel(l.level);
        }, (e: unknown) => { if (timer.current === interval) setError(errorText(e)); });
      }, 120);
      timer.current = interval;
    } catch (e) {
      if (live.current) setError(errorText(e));
    } finally {
      starting.current = false;
      if (live.current && timer.current === null) setPhase("idle");
    }
  };
  const locked = phase === "recording" || phase === "starting";
  const close = () => {
    if (!live.current || starting.current || timer.current !== null) return;
    live.current = false;
    onClose();
  };
  const stop = async () => {
    const id = session.current;
    if (timer.current === null || !id) return;
    window.clearInterval(timer.current);
    timer.current = null;
    setPhase("saving");
    setLevel(0);
    setError(null);
    let r: Awaited<ReturnType<typeof api.recordStop>>;
    try {
      r = await api.recordStop({ session_id: id, clean, transcribe: true });
    } catch (e) {
      if (live.current && session.current === id) {
        session.current = null;
        setError(errorText(e));
        setPhase("idle");
      }
      return;
    }
    const take = { name: r.name, level_problem: r.level_problem, processing_problem: r.processing_problem };
    if (live.current && session.current === id) {
      setPhase(take);
      onRecorded(r.name);
    }
    if (r.job_id) {
      try {
        await followJob(r.job_id, clean ? "voice_clean" : "voice_transcript");
      } catch (e) {
        if (live.current && session.current === id) setPhase({ ...take, processing_problem: errorText(e) });
        return;
      }
    }
    if (session.current === id && !r.level_problem && !r.processing_problem) close();
  };
  useEscapeLayer(close);

  return (
    <div className="fixed inset-0 z-[70] grid place-items-center glass-scrim anim-fade" onClick={close}>
      <div role="dialog" aria-modal="true" aria-labelledby="rec-title" className="w-[min(92vw,440px)] rounded-xl glass-panel anim-pop p-5 space-y-3" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-center justify-between">
          <span id="rec-title" className="font-semibold flex items-center gap-2"><Mic size={16} className="text-[var(--color-accent)]" />{t("voices.recordTitle")}</span>
          <button onClick={close} disabled={locked} {...named(t("a11y.close"))} className="text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30"><X size={16} /></button>
        </div>
        {saved !== null ? (
          <>
            <p role="status" className="text-[13px] break-words">{t("voices.recordSaved", { name: saved.name })}</p>
            {(saved.level_problem || saved.processing_problem) && (
              <div role="alert" className="space-y-2 text-[12px] text-[var(--color-warn)] break-words">
                {saved.level_problem && <p>{saved.level_problem}</p>}
                {saved.processing_problem && <p>{t("voices.recordProcessingProblem", { error: saved.processing_problem })}</p>}
              </div>
            )}
            <button onClick={close} className="px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[13px]">{t("voices.close")}</button>
          </>
        ) : (
        <>
        <p className="text-[12px] leading-relaxed text-[var(--color-muted)]">{t("voices.recordHint")}</p>
        <label className="block text-[12px] text-[var(--color-muted)]">{t("voices.device")}
          <select value={device} onChange={(e) => setDevice(e.target.value)} disabled={phase !== "idle" || !devices?.length}
            className="mt-1 w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2.5 py-1.5 text-[13px] text-[var(--color-text)]">
            {devices === null && <option>…</option>}
            {devices?.length === 0 && <option value="">{t("voices.noDevices")}</option>}
            {devices?.map((d) => <option key={d} value={d}>{d}</option>)}
          </select>
        </label>
        <label className="block text-[12px] text-[var(--color-muted)]">{t("voices.name")}
          <input value={name} onChange={(e) => setName(e.target.value)} disabled={phase !== "idle"} placeholder={t("voices.namePlaceholder")} maxLength={48}
            className="mt-1 w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2.5 py-1.5 text-[13px] text-[var(--color-text)] focus:border-[var(--color-accent)] focus:outline-none" />
        </label>
        <div className="flex items-center gap-3">
          <div className="flex-1 h-2 rounded-full bg-[var(--color-surface-2)] overflow-hidden" role="meter" aria-label={t("voices.level")} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(Math.min(1, level * 1.4) * 100)}>
            <div className="h-full bg-[var(--color-accent)] transition-[width] duration-100" style={{ width: `${Math.min(100, level * 140)}%` }} />
          </div>
          <span className="mono text-[12px] tabnum w-12 text-right text-[var(--color-muted)]">{Math.floor(seconds / 60)}:{String(seconds % 60).padStart(2, "0")}</span>
        </div>
        {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
        <div className="flex items-center justify-between gap-2">
          <span className="text-[11px] text-[var(--color-muted)]">{clean ? t("voices.willClean") : t("voices.willNotClean")}</span>
          {phase === "recording" ? (
            <button onClick={stop} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-warn)] text-[var(--color-on-accent)] text-[13px] font-semibold"><Square size={13} />{t("voices.recordStop")}</button>
          ) : (
            <button onClick={(e) => { if (byPerson(e)) void start(); }} {...PERSON_ONLY} disabled={phase !== "idle" || !devices?.length} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40"><Mic size={13} />{t("voices.recordStart")}</button>
          )}
        </div>
        </>
        )}
      </div>
    </div>
  );
}
