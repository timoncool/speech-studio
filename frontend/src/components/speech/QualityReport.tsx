import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { CheckCircle2, Loader2, ScanSearch, Wrench, X } from "lucide-react";
import { speechApi, type Block, type QualityLight, type QualityReport as Report, type SpeechProject } from "../../lib/speech";
import { followJob } from "../../lib/followJob";
import { ApiError, JobCancelledError } from "../../lib/api";
import { recheckIds, recheckResult } from "../../lib/recheckBook";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import HeardDiff from "./HeardDiff";
import ReferenceBleed from "./ReferenceBleed";
import RecognitionAdvisory, { type DiagnosticActivity } from "./RecognitionAdvisory";
import { Tip } from "../Hint";

const LIGHT_COLOR: Record<QualityLight, string> = { green: "var(--color-good)", amber: "var(--color-warn)", red: "var(--color-bad)", none: "var(--color-muted)" };

/** The project's light in the editor's bar: the share of checked takes that passed; a click opens the report. */
export function QualityButton({ pid, version, onOpen }: { pid: string; version: unknown; onOpen: () => void }) {
  const { t } = useTranslation();
  const [r, setR] = useState<Report | null>(null);
  useEffect(() => {
    let current = true;
    const id = window.setTimeout(() => {
      speechApi.quality(pid).then(report => { if (current) setR(report); }, () => { if (current) setR(null); });
    }, 700);
    return () => { current = false; window.clearTimeout(id); };
  }, [pid, version]);
  if (!r || r.ready === 0) return null;
  const label = r.checked ? t("quality.passedOf", { passed: r.passed, checked: r.checked }) : t("quality.notChecked");
  return (
    <button onClick={onOpen} aria-label={label} className="hidden sm:inline-flex shrink-0 whitespace-nowrap items-center gap-1.5 px-2 py-1 rounded-md text-[11px] text-[var(--color-muted)] hover:text-[var(--color-text)]" title={t("quality.lightHint", { green: Math.round(r.green * 100), amber: Math.round(r.amber * 100) })}>
      <span className="w-2 h-2 rounded-full shrink-0" style={{ background: LIGHT_COLOR[r.light] }} aria-hidden />{label}
    </button>
  );
}

type QualityReportProps = {
  pid: string;
  blocks: Block[];
  onJump: (id: string) => void;
  onChanged: () => void;
  onClose: () => void;
  flushStrict?: () => Promise<void>;
  strictness?: SpeechProject["settings"]["qc"]["strictness"];
  diagnosticStatus?: SpeechProject["status"];
  diagnosticActivity?: DiagnosticActivity;
  isDiagnosticCurrent?: () => boolean;
};

/** How the voicing sounds by the check of its takes: the light, what is not checked yet (checked on a click), and the
 * failed takes, the worst first, with what the text says and what was heard; a click goes to the block. */
export default function QualityReport(props: QualityReportProps) {
  return <ProjectReport key={props.pid} {...props} />;
}

function ProjectReport({ pid, blocks, onJump, onChanged, onClose, diagnosticStatus, diagnosticActivity, isDiagnosticCurrent, flushStrict, strictness }: QualityReportProps) {
  const { t, i18n } = useTranslation();
  const [snapshot, setSnapshot] = useState<{ report: Report; blocks: Block[] } | null>(null);
  const r = snapshot?.report;
  const closeButton = useRef<HTMLButtonElement>(null);
  const initialBlocks = useRef(blocks);
  const [error, setError] = useState<string | null>(null);
  const [phase, setPhase] = useState<"idle" | "saving" | "saved" | "recheck" | "check" | "fix">("idle");
  const checking = phase !== "idle";
  const [result, setResult] = useState<ReturnType<typeof recheckResult> | null>(null);
  const locked = useRef(false);
  const mounted = useRef(false);
  const loadVersion = useRef(0);
  useLayoutEffect(() => {
    mounted.current = true;
    const opener = document.activeElement;
    closeButton.current?.focus();
    return () => {
      mounted.current = false;
      loadVersion.current++;
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus({ preventScroll: true });
    };
  }, []);
  const [fixing, setFixing] = useState<string | null>(null);
  const [fixed, setFixed] = useState<Record<string, string>>({});
  const [invalidatedStatus, setInvalidatedStatus] = useState<SpeechProject["status"]>();
  const lastStatus = useRef(diagnosticStatus);
  useLayoutEffect(() => {
    if (diagnosticStatus) lastStatus.current = diagnosticStatus;
  }, [diagnosticStatus]);
  // Reloading the verdict does not confirm the project's takes. Wait for a new status from the editor.
  const changed = () => {
    setInvalidatedStatus(lastStatus.current);
    onChanged();
  };
  useEscapeLayer(() => { if (!checking) onClose(); });
  const load = async () => {
    const version = ++loadVersion.current;
    const report = await speechApi.quality(pid);
    if (version === loadVersion.current) setSnapshot({ report, blocks });
  };
  useEffect(() => {
    const version = ++loadVersion.current;
    speechApi.quality(pid).then(
      report => { if (version === loadVersion.current) setSnapshot({ report, blocks: initialBlocks.current }); },
      (e: unknown) => { if (version === loadVersion.current) setError(errorText(e)); },
    );
  }, [pid]);
  const begin = (action: "saving" | "check" | "fix") => {
    if (locked.current || !mounted.current) return false;
    locked.current = true;
    loadVersion.current++;
    setPhase(action);
    setError(null);
    setResult(null);
    return true;
  };
  const finish = () => {
    locked.current = false;
    setPhase("idle");
    setFixing(null);
  };
  const failed = (e: unknown) => {
    if (!mounted.current) return;
    setError(e instanceof JobCancelledError ? t("jobs.state.cancelled") : errorText(e));
  };
  const check = async (ids?: string[]) => {
    if (!ids && !begin("check")) return;
    try {
      const queued = await (ids ? speechApi.check(pid, ids) : speechApi.check(pid));
      if (!mounted.current) return;
      if (typeof queued?.job_id !== "string" || !queued.job_id.trim()) throw new ApiError("invalid_response", "job_id");
      const outcome = await followJob(queued.job_id, "synth");
      if (!mounted.current) return;
      const accepted = ids ? recheckResult(outcome, ids) : null;
      changed();
      await load();
      if (mounted.current) setResult(accepted);
    } catch (e) {
      if (mounted.current) setInvalidatedStatus(diagnosticStatus);
      failed(e);
    } finally { finish(); }
  };
  const recheck = async () => {
    if (!flushStrict || !begin("saving")) return;
    try {
      await flushStrict();
      if (mounted.current) setPhase("saved");
    } catch (e) { failed(e); finish(); }
  };
  // The writer can resolve flushStrict before React commits the saved revision.
  const startSaved = useEffectEvent(() => {
    try {
      if (!isDiagnosticCurrent?.() || diagnosticActivity?.isBusy() || !strictness) throw new Error(t("speech.changedElsewhere"));
      const ids = recheckIds(blocks, diagnosticStatus);
      if (!ids.length) { finish(); return; }
      setPhase("recheck");
      void check(ids);
    } catch (e) { failed(e); finish(); }
  });
  useEffect(() => {
    if (phase !== "saved") return;
    // Let the committed project snapshot settle. Discard the callback when
    // Strict Mode replays this effect or the user leaves the report.
    let current = true;
    queueMicrotask(() => {
      if (current && mounted.current) startSaved();
    });
    return () => { current = false; };
  }, [phase]);
  const fix = async (ids: string[]) => {
    if (!begin("fix")) return;
    try {
      for (const id of ids) {
        setFixing(id);
        const queued = await speechApi.fix(pid, id);
        if (!mounted.current) return;
        const r = (await followJob(queued.job_id, "synth")) as { mode: string; passed: boolean; sentences: number[]; cuts: number };
        if (!mounted.current) return;
        setFixed((all) => ({ ...all, [id]: r.passed ? t(`quality.fixed_${r.mode === "whole" ? "whole" : "patch"}`, { sentences: r.sentences.join(", "), cuts: r.cuts }) : t("quality.fixFailed") }));
        changed();
      }
      await load();
    } catch (e) { setInvalidatedStatus(diagnosticStatus); failed(e); } finally { finish(); }
  };
  const candidates = flushStrict && strictness ? recheckIds(blocks, diagnosticStatus).length : 0;
  const number = (id: string) => blocks.findIndex((b) => b.id === id) + 1;
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade p-4" onClick={() => { if (!checking) onClose(); }}>
      <div role="dialog" aria-modal="true" aria-labelledby="quality-title" onClick={(e) => e.stopPropagation()}
        className="w-[min(94vw,720px)] max-h-[86vh] flex flex-col rounded-xl glass-panel anim-pop overflow-hidden">
        <div className="flex items-center gap-2 px-4 py-3 border-b border-[var(--color-border)]">
          <h2 id="quality-title" className="font-semibold">{t("quality.title")}</h2>
          <button ref={closeButton} onClick={onClose} disabled={checking} className="ml-auto p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("a11y.close"))}><X size={16} /></button>
        </div>
        <div className="flex-1 min-h-0 overflow-y-auto px-4 py-3 space-y-3">
          {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error} {r && t("speech.recheckBookPrevious")}</p>}
          {!r && !error && <Loader2 size={16} className="animate-spin text-[var(--color-muted)]" />}
          {r && (
            <>
              <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[13px]">
                <span className="w-3 h-3 rounded-full shrink-0" style={{ background: LIGHT_COLOR[r.light] }} aria-hidden />
                <span className="font-medium">{r.ready === 0 ? t("quality.nothingVoiced") : r.checked ? t("quality.passedOf", { passed: r.passed, checked: r.checked }) : t("quality.notChecked")}</span>
                {r.ready > 0 && r.ready < r.total && <span className="text-[12px] text-[var(--color-muted)]">{t("quality.notVoiced", { n: r.total - r.ready })}</span>}
              </div>
              <p className="text-[11px] text-[var(--color-muted)]">{t("quality.lightHint", { green: Math.round(r.green * 100), amber: Math.round(r.amber * 100) })}</p>
              {r.unchecked.length > 0 && (
                <div className="flex flex-wrap items-center gap-2 rounded-lg border border-[var(--color-border)] px-3 py-2 text-[12px]">
                  <span className="flex-1 min-w-48">{t("quality.uncheckedNote", { n: r.unchecked.length })}</span>
                  <button onClick={() => void check()} disabled={checking} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] font-semibold disabled:opacity-40">
                    {phase === "check" ? <Loader2 size={13} className="animate-spin" /> : <ScanSearch size={13} />}{t("quality.check", { n: r.unchecked.length })}
                  </button>
                </div>
              )}
              {flushStrict && strictness && (
                <div className="space-y-2 rounded-lg border border-[var(--color-border)] px-3 py-2 text-[12px]">
                  <div className="flex flex-wrap items-center gap-2">
                    <button type="button" onClick={() => void recheck()} disabled={checking || !candidates} aria-describedby="recheck-hint"
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] hover:border-[var(--color-accent)] disabled:opacity-40">
                      {phase === "saving" || phase === "saved" || phase === "recheck" ? <Loader2 size={13} className="animate-spin" /> : <ScanSearch size={13} />}
                      {t("speech.recheckBook", { n: candidates.toLocaleString(i18n.language) })}
                    </button>
                    <span>{t("speech.strictness")}: {t(`speech.strictness_${strictness}`)}</span>
                  </div>
                  <p id="recheck-hint" className="text-[var(--color-muted)]">{t("speech.recheckBookHint")}</p>
                  {result && <p role="status">{t("speech.recheckBookDone", {
                    checked: result.checked.toLocaleString(i18n.language), failed: result.failed.toLocaleString(i18n.language),
                  })}</p>}
                </div>
              )}
              {r.checked > 0 && r.worst.length === 0 && <p className="flex items-center gap-2 text-[13px]"><CheckCircle2 size={15} style={{ color: "var(--color-good)" }} />{t("quality.allPassed")}</p>}
              {r.worst.length > 1 && (
                <Tip text={t("quality.fixHint")}><button onClick={() => void fix(r.worst.map((w) => w.block))} disabled={checking} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40"><Wrench size={13} />{t("quality.fixAll", { n: r.worst.length })}</button></Tip>
              )}
              {Object.entries(fixed).filter(([id]) => !r.worst.some((w) => w.block === id)).map(([id, note]) => <p key={id} className="text-[12px]">{t("lint.block", { n: number(id), speaker: blocks.find((b) => b.id === id)?.speaker ?? "" })}: {note}</p>)}
              {r.worst.length > 0 && <h3 className="text-[12px] font-semibold">{t("quality.worst", { n: r.worst.length })}{r.worst.length > 1 && <span className="font-normal text-[var(--color-muted)]"> · {t("quality.worstFirst")}</span>}</h3>}
              <ul className="space-y-2">
                {r.worst.map((w) => (
                  <li key={w.block} className="flex items-start gap-2 rounded-lg border border-[var(--color-border)] hover:border-[var(--color-accent)]">
                    <button disabled={checking} onClick={() => {
                      if (locked.current || (isDiagnosticCurrent && !isDiagnosticCurrent())
                        || !blocks.some(b => b.id === w.block && b.active === w.take)) return;
                      onJump(w.block); onClose();
                    }} data-mcp-row={`block ${number(w.block)} ${w.speaker}`}
                      className="flex-1 min-w-0 text-left px-3 py-2 space-y-1">
                      <span className="block text-[11px] text-[var(--color-muted)] truncate">{[t("lint.block", { n: number(w.block), speaker: w.speaker }), w.chapter, t("quality.take", { n: w.take })].filter(Boolean).join(" · ")}</span>
                      <span className="block text-[12px] line-clamp-2">{w.text}</span>
                      {w.text_checked && <HeardDiff off={w.off} />}
                      <span className="flex flex-wrap gap-1 text-[11px]">
                        {w.text_checked && !w.passed && <span className="px-1.5 rounded bg-[var(--color-surface-2)] text-[var(--color-warn)]">{t("quality.wer", { wer: Math.round(w.wer * 100) })}</span>}
                        {w.similar === false && <span className="px-1.5 rounded bg-[var(--color-surface-2)] text-[var(--color-warn)]">{t("quality.otherVoice")}</span>}
                        {w.issues.map((i) => <span key={i} className="px-1.5 rounded bg-[var(--color-surface-2)] text-[var(--color-warn)]">{t(`speech.qcIssue_${i}`)}</span>)}
                        {!w.text_checked && <span className="px-1.5 rounded bg-[var(--color-surface-2)] text-[var(--color-muted)]">{t("quality.wordsUnchecked")}</span>}
                      </span>
                      {fixed[w.block] && <span className="block text-[11px] text-[var(--color-muted)]">{fixed[w.block]}</span>}
                    </button>
                    <Tip text={t("quality.fixHint")} className="shrink-0 m-2 inline-flex"><button onClick={() => void fix([w.block])} disabled={checking} className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40">
                      {fixing === w.block ? <Loader2 size={12} className="animate-spin" /> : <Wrench size={12} />}{t("quality.fix")}
                    </button></Tip>
                  </li>
                ))}
              </ul>
              {!!r.reference_hints?.length && !checking && snapshot && (
                <ReferenceBleed pid={pid} hints={r.reference_hints} original={snapshot.blocks} blocks={blocks}
                  status={diagnosticStatus} invalid={!!error || (!!invalidatedStatus && diagnosticStatus === invalidatedStatus)}
                  activity={diagnosticActivity} isCurrent={isDiagnosticCurrent}
                  onJump={(id) => { onJump(id); onClose(); }} />
              )}
              <RecognitionAdvisory key={pid} blocks={blocks}
                status={checking || diagnosticStatus === invalidatedStatus ? undefined : diagnosticStatus}
                activity={diagnosticActivity} isCurrent={isDiagnosticCurrent}
                onJump={(id) => { onJump(id); onClose(); }} />
            </>
          )}
        </div>
      </div>
    </div>
  );
}
