import { useCallback, useId, useLayoutEffect, useRef, useState, type RefObject } from "react";
import type { ConversionRequest, RvcRequest, SeedVCRequest, TransferBinding } from "../../lib/api";
import ConversionProfile from "./ConversionProfile";
import ConfirmDialog from "../ConfirmDialog";
import FieldDictation from "../FieldDictation";
import { readDraft, writeDraft, type ClipDraft, type DraftMode, type TransferDraft, type TransferDrafts, type Trial } from "./transferDraft";
import { useTranslation } from "react-i18next";
import { AudioLines, Languages, Loader2, Save, X } from "lucide-react";
import samples from "../../data/voiceTransferSamples.json";
import { named } from "../../lib/a11y";
import { api, ApiError, JobCancelledError, jobFailure, journalApi, type TransferChoice, type VoiceEntry } from "../../lib/api";
import { overlayOpen, useEscapeLayer } from "../../lib/escape";
import { rememberDialogSource } from "../../lib/dialogFocus";
import { openSettings } from "../../lib/settingsNav";
import { playSfx } from "../../lib/sfx";
import { runningProgress, useStore } from "../../store";
import { errorText, voiceLabel } from "../../lib/voices";
import TransferDialog from "./TransferDialog";
import TransferAssistant from "./TransferAssistant";
import TrialComparison from "./TrialComparison";

type TransferLanguage = keyof typeof samples;
function sameMeanRequest(a: ConversionRequest["meanvc2"], b: ConversionRequest["meanvc2"]) {
  if (!a || !b) return a === b;
  return a.release_id === b.release_id && a.targetId === b.targetId && a.plannedTargetId === b.plannedTargetId
    && a.revision === b.revision && a.seed === b.seed;
}

function sameRvcRequest(a?: RvcRequest, b?: RvcRequest) {
  if (!a || !b) return a === b;
  return a.release_id === b.release_id && a.targetId === b.targetId && a.plannedTargetId === b.plannedTargetId
    && a.revision === b.revision && a.options?.voice_id === b.options.voice_id
    && a.options.pitch_extractor === b.options.pitch_extractor && a.options.semitone_shift === b.options.semitone_shift
    && a.options.unvoiced_protection === b.options.unvoiced_protection
    && a.options.retrieval_blend === b.options.retrieval_blend;
}
function sameSeedRequest(a?: SeedVCRequest, b?: SeedVCRequest) {
  if (!a || !b) return a === b;
  return a.release_id === b.release_id && a.targetId === b.targetId && a.plannedTargetId === b.plannedTargetId
    && a.revision === b.revision && a.options?.route === b.options.route && a.options.seed === b.options.seed
    && a.options.num_inference_steps === b.options.num_inference_steps
    && a.options.intelligibility_guidance_scale === b.options.intelligibility_guidance_scale
    && a.options.similarity_guidance_scale === b.options.similarity_guidance_scale;
}
const languages = Object.keys(samples) as TransferLanguage[];

const journalCodes = new Set([
  "transfer_gone", "transfer_model_missing", "duplicate", "invalid_response", "invalid_request",
  "missing_contract", "missing_release", "unavailable", "job",
]);
const journalReasons = new Set(["disk full", "offline", "engine failed"]);

function journalCause(problem: unknown) {
  if (problem instanceof ApiError) {
    const code = problem.code;
    return journalCodes.has(code) ? code : "unknown_error";
  }
  if (problem instanceof Error) {
    const reason = problem.message;
    if (journalReasons.has(reason)) return reason;
  }
  return "unknown_error";
}

const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2.5 py-1.5 text-[13px] focus:border-[var(--color-accent)] focus:outline-none disabled:opacity-60";
const secondary = "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";
const primary = "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold disabled:opacity-40";

function suggestedName(voice: string, lang: TransferLanguage) {
  const base = Array.from(voice).slice(0, 45).join("").trimEnd();
  return `${base} ${lang.toUpperCase()}`;
}

type Props = { source: VoiceEntry; onClose: () => void; onKept: (name: string) => void; drafts?: TransferDrafts };

function pauseOthers(player: HTMLAudioElement) {
  const dialog = player.closest('[role="dialog"]');
  if (!dialog) return player.pause();
  for (const other of dialog.querySelectorAll("audio")) {
    if (other !== player) other.pause();
  }
}

function Recording({ name, revision, label }: { name: string; revision: string; label: string }) {
  const { t } = useTranslation();
  const [failed, setFailed] = useState(false);
  const ref = useRef<HTMLAudioElement>(null);
  useLayoutEffect(() => {
    const player = ref.current!;
    return () => player.pause();
  }, []);
  return <div className="space-y-1 text-[13px] [overflow-wrap:anywhere]">
    <p className="font-semibold">{label}</p>
    <audio ref={ref} controls preload="none" className="block w-full" aria-label={label}
      src={api.voiceSampleUrl(name, false, revision)} onPlay={event => pauseOthers(event.currentTarget)}
      onError={() => setFailed(true)} onPlaying={() => setFailed(false)} />
    {failed && <p role="alert">{t("uxtransfer.playback")}</p>}
  </div>;
}

function Player({ audio, id, positions, label, onError, onEnded }: {
  onEnded?: () => void;
  audio: Blob; id: string; positions: Map<string, number>; label: string; onError: () => void;
}) {
  const ref = useRef<HTMLAudioElement>(null);
  useLayoutEffect(() => {
    const player = ref.current!;
    const url = URL.createObjectURL(audio);
    const resume = () => {
      const time = positions.get(id);
      if (time && (!Number.isFinite(player.duration) || time < player.duration)) player.currentTime = time;
    };
    player.addEventListener("loadedmetadata", resume, { once: true });
    player.src = url;
    return () => {
      player.removeEventListener("loadedmetadata", resume);
      if (player.readyState || player.currentTime) positions.set(id, player.ended ? 0 : player.currentTime);
      player.pause();
      player.removeAttribute("src");
      URL.revokeObjectURL(url);
    };
  }, [audio, id, positions]);
  return <audio ref={ref} controls preload="metadata" aria-label={label} className="block w-full"
    onEnded={onEnded} onError={onError} onPlay={e => pauseOthers(e.currentTarget)} />;
}

export default function VoiceTransfer(props: Props) {
  const { name, revision, audio_revision } = props.source;
  const [local] = useState<TransferDrafts>(() => new Map());
  const restoreFocus = useRef<(() => void) | null>(null);
  useLayoutEffect(() => () => restoreFocus.current?.(), []);
  const identity = JSON.stringify([name, revision, audio_revision]);
  return <TransferWindow key={identity} {...props} restoreFocus={restoreFocus} identity={identity} drafts={props.drafts ?? local} />;
}

type WindowProps = Props & { identity: string; drafts: TransferDrafts; restoreFocus: RefObject<(() => void) | null> };

function TransferWindow(props: WindowProps) {
  const [generation, setGeneration] = useState(0);
  const [mode, setMode] = useState<"initial" | "text" | "conversion">("initial");
  const conversion = mode === "conversion";
  const reset = () => setGeneration(n => n + 1);
  return <>
    {!conversion && <TransferSession key={generation} {...props} active conversion={false}
      switchMode={() => setMode("conversion")} reset={reset} />}
    {mode !== "initial" && <TransferSession {...props} active={conversion} conversion
      switchMode={() => setMode("text")} reset={reset} />}
  </>;
}

function TransferSession({ source, onClose, onKept, drafts, identity, reset, conversion, active, switchMode, restoreFocus }: WindowProps & {
  conversion: boolean; active: boolean; switchMode: () => void;
  reset: () => void;
}) {
  const sampleId = useId();
  const { t, i18n } = useTranslation();
  const label = voiceLabel(source);
  const display = new Intl.DisplayNames([i18n.resolvedLanguage ?? i18n.language], { type: "language" });
  const [saved] = useState(() => conversion ? undefined : readDraft(drafts, identity));
  const [request, setRequest] = useState<ConversionRequest | null>(null);
  const activeRequest = useRef<ConversionRequest | null>(null);
  const [receipt, setReceipt] = useState<TransferBinding>();
  const [heard, setHeard] = useState(false);
  const [lang, setLang] = useState<TransferLanguage>(saved?.lang ?? (source.card.lang === "zh" ? "en" : "zh"));
  const [texts, setTexts] = useState<TransferDraft["texts"]>(() => saved?.texts ?? {});
  const text = texts[lang] ?? samples[lang];
  const sampleArea = useRef<HTMLTextAreaElement>(null);
  const [name, setName] = useState(() => conversion ? "" : saved?.name ?? suggestedName(label, lang));
  const [selected, setSelected] = useState(saved?.selected ?? null);
  const [trials, setTrials] = useState<(Trial & { recipe?: TransferChoice })[]>(() => saved ? saved.trials : []);
  const [sounds, setSounds] = useState(() => new Map<string, Blob>());
  const [comparison, setComparison] = useState<Blob[]>(() => saved ? saved.comparison : []);
  const comparisonTrials = comparison.length ? comparison.map((_, index) => ({
    id: String(index), sampleFirst: false, revealed: false,
  })) : trials;
  const [comparisonChoice, setComparisonChoice] = useState<number | null>(null);
  const [comparing, setComparing] = useState(false);
  const [positions] = useState(() => saved?.positions ?? new Map<string, number>());
  const [editingClip, setEditingClip] = useState(saved?.editingClip ?? false);
  const [fragment, setFragment] = useState<ClipDraft | null>(saved?.fragment ?? null);
  const [chosenMode, setChosenMode] = useState<DraftMode | null>(saved?.mode ?? null);
  const [automatic, setAutomatic] = useState(saved?.automatic ?? false);
  const reference = fragment?.reference;
  const binding = conversion ? receipt : reference && { reference_id: reference.reference_id, generation: reference.generation };
  const mode = reference?.modes.find(item => item.engine === chosenMode?.engine && item.mode === chosenMode.mode);
  const [clip, setClip] = useState<Blob>();
  const [restoring, setRestoring] = useState(!!saved && (!!saved.trials.length || !!saved.fragment?.reference));
  const trial = trials.find(item => item.id === selected);
  const preview = !comparing && !restoring && !editingClip && trial && sounds.has(trial.id) ? trial.id : null;
  const sampleFirst = trial?.sampleFirst;
  const revealed = trial?.revealed;
  const blind = !!preview && !!clip && !revealed;
  const [linked, setLinked] = useState(saved?.linked ?? false);
  const [variant, setVariant] = useState(saved?.variant ?? "");
  const parent = source.card.variant_of || source.name;
  const session = useRef<AbortController | null>(null);
  const [busy, setBusy] = useState<"generate" | "save" | null>(null);
  const inFlight = useRef(false);
  const [jobId, setJobId] = useState<string | null>(null);
  const foregroundJob = useRef<string | null>(null);
  const [stopping, setStopping] = useState(false);
  const [status, setStatus] = useState("");
  const [error, setError] = useState<{ detail: string; missingModel?: boolean } | null>(null);
  useLayoutEffect(() => {
    const controller = new AbortController();
    session.current = controller;
    const signal = controller.signal;
    async function restore() {
      if (!saved || (!saved.trials.length && !saved.fragment?.reference)) return;
      const reference = saved.fragment?.reference;
      const available = new Map<string, Blob>();
      const failures: string[] = [];
      let referenceFailed = false;
      const requests = saved.trials.map(async ({ id }) => {
        try {
          available.set(id, await api.voiceTransferAudio(id, "sample", signal));
        } catch (e) {
          failures.push(errorText(e));
        }
      });
      if (reference) {
        try {
          const blob = await api.voiceTransferAudio(reference.reference_id, "reference", signal);
          if (!signal.aborted) setClip(blob);
        } catch (e) {
          if (signal.aborted) return;
          failures.push(errorText(e));
          referenceFailed = true;
          setFragment({ ...saved.fragment!, reference: undefined });
          setEditingClip(true);
        }
      }
      await Promise.all(requests);
      if (signal.aborted) return;
      if (referenceFailed) available.clear();
      setSounds(available);
      setTrials(saved.trials.filter(item => available.has(item.id)));
      if (saved.selected && !available.has(saved.selected)) setSelected(null);
      if (failures.length) setError({ detail: failures.join("; ") });
      setRestoring(false);
    }
    void restore();
    return () => {
      controller.abort();
      const id = foregroundJob.current;
      if (id) useStore.getState().detachJob(id);
    };
  }, [saved]);
  const [journalError, setJournalError] = useState("");
  const [confirm, setConfirm] = useState(false);
  const dialog = useRef<HTMLDivElement>(null);
  const resetButton = useRef<HTMLButtonElement>(null);
  const close = () => {
    if (busy === "save" || confirm) return;
    setComparing(false);
    onClose();
  };
  useEscapeLayer(close, active, true, dialog);

  const returning = useRef(false);
  useLayoutEffect(() => {
    if (!confirm && returning.current && !overlayOpen()) resetButton.current?.focus();
    returning.current = confirm;
  }, [confirm]);
  useLayoutEffect(() => {
    if (!active) {
      dialog.current?.querySelectorAll("audio").forEach(player => player.pause());
      return;
    }
    restoreFocus.current ??= rememberDialogSource();
    if (!overlayOpen()) dialog.current?.querySelector("button")?.focus();
  }, [active, restoreFocus]);
  useLayoutEffect(() => {
    if (active && !confirm && !overlayOpen() && document.activeElement === document.body) {
      dialog.current?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus();
    }
  }, [active, busy, confirm, blind, restoring, comparing]);
  const initialLang = source.card.lang === "zh" ? "en" : "zh";
  const edited = !!fragment || !!chosenMode || automatic || lang !== initialLang || Object.keys(texts).length > 0 ||
    name !== suggestedName(label, lang) || linked || !!variant;
  const dirty = edited || !!trials.length || !!comparison.length;
  const kept = useRef(false);
  const initialDraft = useRef(saved);
  useLayoutEffect(() => {
    if (restoring || conversion || kept.current) return;
    const updated = initialDraft.current?.updated ?? Date.now();
    initialDraft.current = undefined;
    // A legacy sample ID has no binding to the original server snapshot.
    const bound = trials.filter(({ recipe }) => reference && recipe && recipe.reference_id === reference.reference_id &&
      recipe.generation === reference.generation);
    // Blind comparison can use the original bytes locally, never the unbound IDs for keep.
    const snapshots = !reference && trials.length >= 2 ? trials.map(item => sounds.get(item.id)!) : comparison;
    writeDraft(drafts, identity, edited || bound.length || snapshots.length ? {
      updated, lang, texts, name, linked, variant, fragment, editingClip,
      mode: chosenMode, automatic, trials: bound, selected: bound.some(item => item.id === selected) ? selected : null,
      comparison: snapshots, positions: reference ? positions : new Map(),
    } : undefined);
  }, [conversion, edited, drafts, identity, restoring, reference, lang, texts, name, linked, variant, fragment, editingClip, chosenMode, automatic, trials, selected, positions, sounds, comparison]);
  const clearTrials = useCallback(() => {
    setComparing(false);
    setComparison([]);
    setComparisonChoice(null);
    setTrials([]);
    setSounds(new Map());
    setSelected(null);
  }, []);

  const changeConversion = useCallback((next: ConversionRequest | null) => {
    activeRequest.current = next;
    setRequest(next);
    setReceipt(undefined);
    setHeard(false);
    setError(null);
    setStatus("");
    clearTrials();
  }, [clearTrials]);

  function editText(value: string) {
    setTexts(previous => ({ ...previous, [lang]: value }));
    clearTrials();
    setStatus("");
    setError(null);
  }

  const changeLang = (next: TransferLanguage) => {
    setChosenMode(null);
    setAutomatic(false);
    setClip(undefined);
    setFragment(null);
    setEditingClip(false);
    setLang(next);
    setName(suggestedName(label, next));
    clearTrials();
    setStatus("");
    setError(null);
  };

  const generate = async () => {
    const controller = session.current;
    if (!controller || controller.signal.aborted || inFlight.current) return;
    if (conversion) {
      if (!request) return;
      clearTrials();
      setReceipt(undefined);
      setHeard(false);
    }
    inFlight.current = true;
    setBusy("generate");
    setStatus("");
    setError(null);
    setJournalError("");
    const kind = "voice_transfer";
    const jobLabel = t("jobs.kind.voice_transfer");
    const { signal } = controller;
    let admitted: string | undefined;
    let reported = false;
    let tone: "done" | "error" = "done";
    let message: string = t("bridge.jobDone", { kind: jobLabel });
    let cancelled = false;
    let loadingAudio = false;
    try {
      if (fragment && (!binding || !mode || !clip)) throw new ApiError("invalid_response", "reference");
      const choice = binding && mode && {
        ...binding, engine: mode.engine, mode: mode.mode,
        automatic_stress: mode.engine === "qwen3-tts-ru" && automatic,
        seed: trials[0]?.recipe?.seed,
      };
      const { job_id } = request ? await api.voiceTransfer(request) : await api.voiceTransfer(source.name, lang, text.trim(), choice);
      if (typeof job_id !== "string" || !job_id.trim()) throw new ApiError("invalid_response", "job_id");
      admitted = job_id;
      const store = useStore.getState();
      const terminal = store.terminalJobs.get(job_id);
      reported = !!terminal;
      if (terminal?.status === "cancelled") throw new JobCancelledError();
      if (terminal?.status === "error") throw jobFailure(terminal.error, kind);
      if (!signal.aborted && !terminal) {
        foregroundJob.current = job_id;
        setJobId(job_id);
        store.setProgress(kind, "", null, { id: job_id, phase: "queued" });
      }
      // The job outlives the dialog. Only preview requests belong to the session.
      const result = (terminal ? terminal.result : await api.watchJob(job_id, event => {
        if (event.type === "progress" || event.type === "running" || event.type === "queued") {
          if (signal.aborted) return;
          store.setProgress(event.stage || kind, event.msg || "", event.pct ?? null,
            { id: job_id, phase: event.type === "queued" ? "queued" : "running" }, true);
          if (event.msg) setStatus(event.msg);
        } else {
          reported = useStore.getState().terminalJobs.has(job_id);
          store.recordTerminal(job_id, event.type, event.result, event.error, kind);
        }
      })) as { id: string; recipe?: TransferChoice | (ConversionRequest & TransferBinding) };
      const recipe = result?.recipe;
      if (request && (recipe?.mode !== "conversion" || !recipe.reference_id || recipe.generation !== request.generation ||
          recipe.method !== request.method || recipe.source !== request.source || recipe.source_revision !== request.source_revision ||
          recipe.target !== request.target || recipe.target_revision !== request.target_revision ||
          !sameSeedRequest(recipe.seed_vc, request.seed_vc) ||
          !sameMeanRequest(recipe.meanvc2, request.meanvc2) ||
          !sameRvcRequest(recipe.rvc, request.rvc) ||
          recipe.span?.start !== request.span?.start || recipe.span?.end !== request.span?.end)) {
        throw new ApiError("invalid_response", "recipe");
      }
      if (!request && recipe?.mode === "conversion") throw new ApiError("invalid_response", "recipe");
      if (choice && (result?.recipe?.reference_id !== choice.reference_id || result.recipe.generation !== choice.generation ||
          result.recipe.mode !== choice.mode || result.recipe.engine !== choice.engine)) {
        throw new ApiError("invalid_response", "recipe");
      }
      if (!result || typeof result.id !== "string" || !result.id.trim()) throw new ApiError("invalid_response", "id");
      if (!signal.aborted) {
        setJobId(null);
        loadingAudio = true;
        const blob = await api.voiceTransferAudio(result.id, "sample", signal);
        if (!signal.aborted && request === activeRequest.current) {
          if (recipe?.mode === "conversion") {
            setReceipt({ reference_id: recipe.reference_id, generation: recipe.generation });
          }
          setSounds(previous => new Map(previous).set(result.id, blob));
          setComparison([]);
          setComparisonChoice(null);
          const sampleFirst = crypto.getRandomValues(new Uint8Array(1))[0] < 128;
          const next = { id: result.id, recipe: recipe?.mode === "conversion" ? undefined : recipe, sampleFirst, revealed: false };
          setTrials(previous => [...previous.filter(item => item.id !== result.id), next]);
          setSelected(result.id);
        }
      }
    } catch (e) {
      if (e instanceof JobCancelledError) {
        cancelled = true;
        message = t("jobs.cancelledKind", { kind: jobLabel });
        if (!signal.aborted) setStatus(message);
      } else if (!(loadingAudio && signal.aborted && e instanceof Error && e.name === "AbortError")) {
        tone = "error";
        const detail = journalCause(e);
        message = t("bridge.jobFailed", { kind: jobLabel, error: detail });
        if (!signal.aborted) {
          setStatus("");
          const unavailable = conversion && e instanceof ApiError && ["missing_contract", "missing_release", "unavailable"].includes(e.code);
          setError({ detail: unavailable ? t(request?.rvc ? "uxtransfer.rvc" : "conversion.unavailable") : errorText(e),
            missingModel: unavailable || (e instanceof ApiError && e.code === "transfer_model_missing") });
        }
      }
    }
    try {
      if (reported) return;
      // setProgress normally writes fire-and-forget. Own this write so failure is visible without retrying it.
      try {
        await journalApi.write(tone, message);
      } catch (problem) {
        const warning = t("voices.transferJournal", { error: journalCause(problem) });
        if (!signal.aborted) setJournalError(warning);
        message = tone === "error" ? message + " " + warning : warning;
        tone = "error";
      }
      useStore.setState(state => ({
        activities: [...state.activities, { t: Date.now(), text: message, kind: tone }].slice(-500),
      }));
      const store = useStore.getState();
      const foreground = store.progress.job;
      const newerTerminal = foreground?.phase === "terminal" && foreground.id !== admitted;
      const unrelatedWork = !admitted && (runningProgress(store.progress) || foreground?.phase === "queued");
      if (!unrelatedWork && !(signal.aborted && newerTerminal)) {
        store.setProgress(tone, message, null, admitted ? { id: admitted, phase: "terminal" } : undefined, true);
      }
      if (!cancelled || tone === "error") playSfx(tone === "error" ? "error" : "success");
    } finally {
      if (!signal.aborted) {
        foregroundJob.current = null;
        inFlight.current = false;
        setJobId(null);
        setStopping(false);
        setBusy(null);
      }
    }
  };

  const stop = async () => {
    if (!jobId || stopping) return;
    setStopping(true);
    try {
      await api.cancelJob(jobId);
    } catch (e) {
      setError({ detail: errorText(e) });
      setStopping(false);
    }
  };

  function playbackError(id?: string) {
    setComparison([]);
    setComparisonChoice(null);
    if (id) {
      setTrials(items => items.filter(item => item.id !== id));
      setSounds(previous => {
        const remaining = new Map(previous);
        remaining.delete(id);
        return remaining;
      });
    }
    setComparing(false);
    setSelected(null);
    setError({ detail: t("voices.transferPlaybackError") });
  }

  const save = async () => {
    const signal = session.current?.signal;
    if (!signal || signal.aborted || kept.current || comparison.length) return;
    if (conversion && (!heard || !receipt || !request || activeRequest.current !== request)) return;
    if (!preview || blind || inFlight.current || !name.trim() || (linked && !variant.trim())) return;
    inFlight.current = true;
    setBusy("save");
    setError(null);
    try {
      const link = linked ? { variant_of: parent, variant: variant.trim() } : undefined;
      const { voice } = await api.voiceTransferKeep(preview, name.trim(), link, binding);
      if (!signal.aborted) {
        kept.current = true;
        if (!conversion) drafts.delete(identity);
        onKept(voice.name);
      }
    } catch (e) {
      if (signal.aborted) {
        const message = t("voices.transferKeepFailed", {
          source: /[\\/]/.test(source.name) ? "…" : source.name, error: journalCause(e),
        });
        const failures = [message];
        try {
          await journalApi.write("error", message);
        } catch (problem) {
          failures.push(t("voices.transferKeepJournal", { error: journalCause(problem) }));
        }
        useStore.setState(state => ({
          activities: [...state.activities, ...failures.map(text => ({ t: Date.now(), text, kind: "error" as const }))].slice(-500),
        }));
        return;
      }
      if (e instanceof ApiError && e.code === "transfer_gone") {
        setTrials(items => items.filter(item => item.id !== preview));
        setSelected(null);
      }
      setError({ detail: errorText(e) });
    } finally {
      if (!signal.aborted) {
        inFlight.current = false;
        setBusy(null);
      }
    }
  };

  return (
    <div hidden={!active} inert={!active} className={active ? "fixed inset-0 z-[70] grid place-items-center glass-scrim anim-fade" : "hidden"}
        onMouseDown={e => { if (e.target === e.currentTarget) e.preventDefault(); }}
        onClick={e => e.stopPropagation()}>
      <div ref={dialog} inert={confirm} role={active ? "dialog" : undefined} aria-modal={active} aria-labelledby={active ? "voice-transfer-title" : undefined} className="w-[min(94vw,500px)] max-h-[90vh] space-y-4 overflow-y-auto rounded-xl glass-panel anim-pop p-5 [overflow-wrap:anywhere]" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-center justify-between gap-3">
          <h2 id={active ? "voice-transfer-title" : undefined} className="flex items-center gap-2 font-semibold"><Languages size={17} className="text-[var(--color-accent)]" />{t("voices.transfer")}</h2>
          <button type="button" onClick={close} disabled={busy === "save"} {...named(t("a11y.close"))} className="p-1 text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-40"><X size={16} /></button>
        </div>
        {active && !blind && !comparing && !restoring && <div role="group" aria-label={t("voices.transfer")} className="grid grid-cols-2 gap-1 rounded-lg bg-[var(--color-surface-2)] p-1">
          {[false, true].map(replace => <button key={String(replace)} type="button" disabled={!!busy}
            aria-pressed={replace === conversion} onClick={replace === conversion ? undefined : switchMode}
            className={`${secondary} justify-center aria-pressed:border-[var(--color-accent)] aria-pressed:text-[var(--color-accent)] aria-pressed:font-semibold`}>
            {t(replace ? "uxtransfer.replace" : "uxtransfer.text")}
          </button>)}
        </div>}
        {!conversion && dirty && <div className="flex items-center gap-2 text-[12px]">
          <span>{t("voices.draftWindow")}</span>
          <button ref={resetButton} type="button" disabled={!!busy} className={secondary} onClick={() => setConfirm(true)}>{t("voices.resetTransfer")}</button>
        </div>}
        {restoring && <p role="status">{t("voices.transferWorking")}</p>}
        {comparing && <TrialComparison trials={comparisonTrials} primary={primary} secondary={secondary}
          renderPlayer={(id, side) => <Player audio={comparison.length ? comparison[Number(id)] : sounds.get(id)!}
            id={id} positions={positions} label={side} onError={() => playbackError(comparison.length ? undefined : id)} />}
          onCancel={() => setComparing(false)}
          onApply={id => {
            if (comparison.length) setComparisonChoice(Number(id));
            else setSelected(id);
            setComparing(false);
          }} />}
        {!restoring && !blind && !comparing && <>
        {conversion ? <>
          {source.audio_revision ? <Recording name={source.name} revision={source.audio_revision}
            label={t("uxtransfer.source", { name: label })} /> : <p>{t("uxtransfer.source", { name: label })}</p>}
          <section className="space-y-2 border-t border-[var(--color-border)] pt-3">
            <h3 className="text-[13px] font-semibold">{t("uxtransfer.target")}</h3>
            <ConversionProfile source={source} field={field} secondary={secondary} busy={!!busy}
              change={changeConversion} onClose={close} />
            {request && !request.rvc && <Recording key={JSON.stringify([request.target, request.target_revision])} name={request.target}
              revision={request.target_revision} label={t("uxtransfer.targetSample", { name: request.target })} />}
            {!request && <p className="text-[12px] text-[var(--color-muted)]">{t("uxtransfer.rvcHelp")}</p>}
          </section>
        </> : <>
        <p className="text-[12px] text-[var(--color-muted)]">{t("voices.transferHint", { name: label })}</p>
        <label className="block space-y-1 text-[12px] text-[var(--color-muted)]">
          <span>{t("voices.transferTargetLanguage")}</span>
          <select value={lang} onChange={(e) => changeLang(e.target.value as TransferLanguage)} disabled={!!busy} className={field}>
            {languages.filter((code) => code !== source.card.lang).map((code) => <option key={code} value={code}>{display.of(code) ?? code}</option>)}
          </select>
        </label>
        <label className="block space-y-1 text-[12px] text-[var(--color-muted)]" htmlFor={sampleId}>{t("voices.designSample")}</label>
        <div className="dictation-field">
          <textarea ref={sampleArea} id={sampleId} data-mcp-secret="" lang={lang} value={text} rows={3} maxLength={240} disabled={!!busy} className={`${field} resize-y`} onChange={e => editText(e.target.value)} />
          <FieldDictation area={sampleArea} value={text} onChange={editText} targetKey={identity + lang}
            lang={lang} disabled={!!busy} mcpRedactedSample inset />
        </div>
        {!busy && !editingClip && <TransferAssistant key={JSON.stringify([lang, fragment?.reference?.reference_id])}
          text={text} lang={lang} field={field} secondary={secondary} accept={editText}
          seconds={fragment?.reference && (fragment.reference.span.end - fragment.reference.span.start) / fragment.reference.rate} />}
        <button type="button" disabled={!!busy} className={secondary} onClick={() => {
          clearTrials();
          setError(null);
          setStatus("");
          setClip(undefined);
          setChosenMode(null);
          setAutomatic(false);
          setFragment(fragment ? null : { kind: "current", start: "0", end: "" });
          setEditingClip(!fragment);
        }}>{t(editingClip || clip ? "clipCompare.remove" : "clipCompare.add")}</button>
        {editingClip && fragment && <TransferDialog key={lang} source={source} lang={lang} field={field} secondary={secondary}
          fragment={fragment} onChange={(value, blob) => {
            if (value.kind !== fragment.kind) {
              setChosenMode(null);
              setAutomatic(false);
            }
            if (!value.reference) clearTrials();
            setFragment(value);
            setClip(blob);
          }}
          onReady={() => {
            setError(null);
            if (!chosenMode && reference) {
              const initial = reference.modes.find(item => item.mode === "ref_text") ?? reference.modes[0];
              if (initial) setChosenMode({ engine: initial.engine, mode: initial.mode });
            }
            setEditingClip(false);
          }} />}
        {!editingClip && reference && <label className="block">{t("clipCompare.modes")}
          <select className={field} disabled={!!busy} value={mode ? reference.modes.indexOf(mode) : ""} onChange={e => {
            if (!e.target.value) return;
            const next = reference.modes[Number(e.target.value)];
            setChosenMode({ engine: next.engine, mode: next.mode });
          }}>
            {!mode && <option disabled value="">{t("voices.chooseTransferMode")}</option>}
            {reference.modes.map((item, i) => <option key={item.engine + item.mode} value={i}>
              {item.engine} · {t(item.mode === "timbre" ? "clipCompare.timbre" : "clipCompare.refText")}
            </option>)}
          </select>
          {!mode && <span role="alert">{t(reference.modes.length ? "voices.transferModeUnavailable" : "clipCompare.none")}</span>}
        </label>}
        {!editingClip && mode?.engine === "qwen3-tts-ru" && <label>
          <input type="checkbox" disabled={!!busy} checked={automatic} onChange={e => setAutomatic(e.target.checked)} />
          {t("speech.autoStress")}
        </label>}
        </>}
        {!editingClip && <div className="flex flex-wrap items-center gap-2">
          <button type="button" onClick={() => void generate()} disabled={!!busy || (conversion ? !request : !text.trim() || (!!fragment && !mode))} className={preview ? secondary : primary}>
            {busy === "generate" ? <Loader2 size={14} className="animate-spin" /> : conversion ? <AudioLines size={14} /> : <Languages size={14} />}{t(preview ? "voices.designAgain" : "voices.transferGenerate")}
          </button>
          {jobId && <button type="button" onClick={() => void stop()} disabled={stopping} className={secondary}>{t(stopping ? "jobs.cancelling" : "jobs.cancel")}</button>}
          {(!preview || busy === "generate") && <span role="status" className="text-[12px] text-[var(--color-muted)]">{stopping ? t("jobs.cancelling") : status || (busy === "generate" ? t("voices.transferWorking") : "")}</span>}
        </div>}
        </>}
        {!restoring && !editingClip && !blind && !comparing && (comparisonTrials.length > 1 || (!preview && trials.length > 0)) &&
          <div className="flex flex-wrap gap-2">
            {comparisonTrials.length >= 2 && <button type="button" className={secondary} disabled={!!busy}
              onClick={() => setComparing(true)}>{t("trialComparison.start")}</button>}
            {comparisonChoice !== null && <Player audio={comparison[comparisonChoice]} id={String(comparisonChoice)}
              positions={positions} label={t("voices.transferPreview")} onError={() => playbackError()} />}
            {comparison.length > 0 && <p role="status" className="text-[12px]">{t("voices.transferRegenerate")}</p>}
            {trials.map((item, index) => <button type="button" key={item.id} className={secondary}
              disabled={!!busy} aria-pressed={item.id === preview} onClick={() => setSelected(item.id)}>
              {t("voices.transferPreview")} { (index + 1).toLocaleString(i18n.language) }
            </button>)}
          </div>}
        {preview && clip && <div className="space-y-2 text-[12px]">
          {[sampleFirst, !sampleFirst].map((sample, index) => {
            const side = t("clipCompare.side", { n: (index + 1).toLocaleString(i18n.language) });
            return <div key={index}>
              {side}{revealed && <> · {t(sample ? "clipCompare.generated" : "clipCompare.source")}</>}
              <Player audio={sample ? sounds.get(preview)! : clip} positions={positions}
                id={sample ? preview : "reference:" + fragment!.reference!.reference_id} label={side}
                onError={() => playbackError(sample ? preview : undefined)} />
            </div>;
          })}
          {blind ? <button type="button" className={primary} onClick={() => setTrials(items =>
            items.map(item => item.id === preview ? { ...item, revealed: true } : item))}>{t("clipCompare.reveal")}</button>
            : <p>{trial?.recipe?.engine} · {t(trial?.recipe?.mode === "timbre" ? "clipCompare.timbre" : "clipCompare.refText")}
              {" "}{t("clipCompare.limits")}</p>}
        </div>}
        {preview && !blind && (
          <div className="space-y-3 border-t border-[var(--color-border)] pt-3">
            {!clip && <Player audio={sounds.get(preview)!} id={preview} positions={positions}
              onEnded={conversion ? () => setHeard(true) : undefined}
              label={t("voices.transferPreview")} onError={() => playbackError(preview)} />}
            <label className="block space-y-1 text-[12px] text-[var(--color-muted)]">
              <span>{t("voices.designName")}</span>
              <input value={name} onChange={(e) => setName(e.target.value)} maxLength={48} disabled={!!busy} className={field} />
            </label>
            {!conversion && <label className="flex items-center gap-2 text-[12px]">
              <input type="checkbox" checked={linked} disabled={!!busy} onChange={e => setLinked(e.target.checked)} />
              {t("voices.variantOf")} {parent}
            </label>}
            {linked && <label className="block space-y-1 text-[12px]">
              <span>{t("voices.variantName")}</span>
              <input className={field} value={variant} disabled={!!busy} maxLength={32} onChange={e => setVariant(e.target.value)} />
            </label>}
            {conversion && !heard && <p className="text-[12px]">{t("conversion.listen")}</p>}
            <button type="button" onClick={() => void save()} disabled={!!busy || !name.trim() || (conversion && !heard) || (linked && !variant.trim())} className={primary}>
              {busy === "save" ? <Loader2 size={14} className="animate-spin" /> : <Save size={14} />}{t(conversion ? "conversion.keep" : "voices.designKeep")}
            </button>
          </div>
        )}
        {!comparing && journalError && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{journalError}</p>}
        {!comparing && error && (
          <div className="space-y-2">
            <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error.detail}</p>
            {error.missingModel && <button type="button" onClick={() => { onClose(); openSettings("models"); }} className={secondary}>{t("prefs.sections.models")}</button>}
          </div>
        )}
      </div>
      {confirm && <ConfirmDialog danger title={t("voices.resetTransfer")} message={t("voices.resetTransferHint")}
        confirmLabel={t("voices.resetTransfer")} onCancel={() => setConfirm(false)}
        onConfirm={() => { drafts.delete(identity); reset(); }} />}
    </div>
  );
}
