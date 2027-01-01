import { useCallback, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2, Pause, Play, Scale, X } from "lucide-react";
import { confirmedPair, engineOf, speechApi, voiceOf, type AbPair, type Block, type SpeechProject, type Take } from "../../lib/speech";
import { isCloudEngine, matWav, useEngines, useMatCam } from "../../lib/engines";
import { useVoices } from "../../lib/voices";
import { decide } from "../../lib/directorReview";
import { api, ApiError, SELECTION_CHANGED } from "../../lib/api";
import { activeTake, MAT3, matReady, referenceProblem, sameSpeechProfile, type AbSide } from "../../lib/speech";
import ModelSpeechProfile from "./ModelSpeechProfile";
import { followJob } from "../../lib/followJob";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import VoicePicker from "./VoicePicker";

type Side = Omit<AbSide, "take">;
type Field = "engine" | "voice" | "profile";

/** Which take sounds first in the blind comparison: either, by chance. */
function blindOrder(): number[] {
  return Math.random() < 0.5 ? [0, 1] : [1, 0];
}

/** Two engines on one block, heard without their names: a take by each, played as variant 1 and 2 in an order drawn
 * at random; the one picked becomes the block's take, engine and voice, and the names are shown after the choice. */
type Props = {
  pid: string; project: SpeechProject; block: Block;
  onPick: (change: Partial<Block>) => void; onReload: () => Promise<void> | void; onClose: () => void;
};

export default function EngineAB(props: Props) {
  const { project, block } = props;
  const profile = (project.settings.one_voice ? project.settings.params :
    block.params ?? project.cast_params?.[block.speaker] ?? project.settings.params).model_profile;
  return <Comparison key={JSON.stringify([props.pid, block.id, block.text, block.speaker, block.lang, project.settings.lang])}
    {...props} profile={profile} />;
}

type Problem = "incompletePair" | "qualityFailed" | "sourceChanged" | "expiredPair" | "playbackFailed" | "voteFailed" | "pairFailed";
const conflict = (e: unknown) => e instanceof ApiError && ["project_changed", "http_409"].includes(e.code);

function Comparison({ pid, project, block, onReload, onClose, profile }: Props & { profile?: Side["model_profile"] }) {
  const { t, i18n } = useTranslation();
  const number = new Intl.NumberFormat(i18n.language).format;
  const catalog = useEngines();
  const library = useVoices();
  const engines = catalog?.filter(e => e.id.trim() && !isCloudEngine(e.id) && !e.unavailable) || [];
  const current = engineOf(project, block);
  const [sides, setSides] = useState<Side[] | null>(null);
  const [pair, setPair] = useState<AbPair | null>(null);
  const [order, setOrder] = useState<number[]>([0, 1]);
  const [vote, setVote] = useState<{ picked: number | null; recordings: Take[] } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setProblem] = useState<Problem | null>(null);
  const [referenceError, setReferenceError] = useState<{ index: number; key: NonNullable<ReturnType<typeof referenceProblem>> } | null>(null);
  const reasonId = useId();
  const [languageControl, setLanguageControl] = useState<HTMLSelectElement | null>(null);
  const languageLabel = t("neuTts.language");
  const watchProfile = useCallback((side: HTMLFieldSetElement | null) => {
    if (!side) return;
    // The editable language field mounts after the profile route has loaded.
    const sync = () => {
      const language = [...side.querySelectorAll<HTMLSelectElement>("label select")].find(select =>
        !select.disabled && select.closest("label")?.firstChild?.textContent === languageLabel);
      setLanguageControl(language ?? null);
    };
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(side, { childList: true, subtree: true, attributeFilter: ["disabled"] });
    return () => { observer.disconnect(); setLanguageControl(null); };
  }, [languageLabel]);
  const locked = useRef(false);
  const controller = useRef(new AbortController());
  const dialog = useRef<HTMLDivElement>(null);
  const profiled = !!profile || !!sides?.some(side => side.model_profile);
  const [playing, setPlaying] = useState<number | null>(null);
  const audio = useRef<HTMLAudioElement | null>(null);
  const stop = () => { const el = audio.current; audio.current = null; el?.pause(); setPlaying(null); };
  useLayoutEffect(() => {
    const task = new AbortController();
    controller.current = task;
    return () => {
      task.abort();
      const el = audio.current;
      audio.current = null;
      el?.pause();
    };
  }, []);
  useLayoutEffect(() => {
    if (!profiled) return;
    function changed() {
      controller.current.abort();
      controller.current = new AbortController();
      stop();
      setPair(null);
      setVote(null);
      setBusy(false);
      locked.current = false;
      setReferenceError(null);
      setProblem("sourceChanged");
    }
    window.addEventListener(SELECTION_CHANGED, changed);
    return () => window.removeEventListener(SELECTION_CHANGED, changed);
  }, [profiled]);
  const close = () => { if (!locked.current) { stop(); onClose(); } };
  useEscapeLayer(close, true, true, dialog);
  const name = (id: string) => engines.find((e) => e.id === id)?.name ?? id;
  const describe = (voice: string, take: Take) => {
    const kind = take.origin?.voice?.kind;
    if (take.matched_audio || kind === "continuation") return t("enginePairUi.linkedSource");
    if (voice.startsWith("ref:") || kind === "own_ref") return t("speech.ownRef");
    if (/[\\/:]/.test(voice)) return t("enginePairUi.unavailableHistory");
    return voice || t("speech.baseVoice");
  };
  const lang = block.lang || project.settings.lang;
  const inherited = voiceOf(project, block);
  const previous = useMemo(() => {
    if (!project.settings.continuation) return null;
    const blocks = project.chapters.flatMap(chapter => chapter.blocks);
    for (let i = blocks.findIndex(row => row.id === block.id) - 1; i >= 0; i--) {
      const row = blocks[i];
      if (row.hidden || !/[\p{L}\p{N}]/u.test(row.text) || voiceOf(project, row) !== inherited) continue;
      const take = activeTake(row);
      return take && !take.alignment_trial && take.source !== "private" && take.duration > 0.5 ? take : null;
    }
    return null;
  }, [project, block.id, inherited]);
  const continues = (engine: typeof engines[number]) => engine.continuation && previous
    && (engine.ref_max_secs == null || previous.duration <= engine.ref_max_secs + 0.5);
  const supports = (e: typeof engines[number]) => !e.languages.length || lang === "auto" || e.languages.includes(lang);
  const issue = ({ engine, voice, model_profile }: Side): { field: Field; message: string } | null => {
    const e = engines.find(x => x.id === engine);
    if (!e) return { field: "engine", message: t("appleSetup.choose") };
    if (!supports(e)) return { field: "engine", message: t("engineLanguage.unsupported", { engine: e.name, lang }) };
    if (model_profile && engine !== "audio8") return { field: "engine", message: t("modelSpeech.unsupported") };
    if (lang !== "auto" && model_profile?.request.language && model_profile.request.language !== lang)
      return { field: "profile", message: t("engineLanguage.conflict") };
    if (voice === null && block.match_previous && engine === "drama3") return null;
    if (voice === null && block.own_ref?.file && e.clone !== "none")
      return (model_profile || e.ref_text_required) && !block.own_ref.text.trim()
        ? { field: "voice", message: t("speech.voiceTranscriptRequired") } : null;
    if (voice === null && continues(e)) return null;
    const value = voice ?? inherited;
    if (!model_profile && (value ? e.presets.some(p => p.id === value) : !e.needs_voice)) return null;
    if (value?.trim() && e.clone !== "none" && !catalog?.some(x => x.presets.some(p => p.id === value))) {
      if (model_profile) return null;
      if (library.error) return { field: "voice", message: t("voice.catalogFailed", { error: library.error }) };
      if (!library.listing) return { field: "voice", message: t("talk.voiceLoading") };
      const matches = library.listing.voices.filter(entry => entry.name === value);
      const entry = matches[0];
      if (matches.length !== 1 || !entry.audio || entry.size <= 0 || entry.card.kind === "preset"
        || library.listing.broken.some(item => item.name === value))
        return { field: "voice", message: t("r34blind.missing") };
      return null;
    }
    return { field: "voice", message: e.clone === "none" ? t("speech.pickVoice") : t("ab.needsVoice", { engine: e.name }) };
  };
  const effectiveVoice = (side: Side) => {
    if (side.voice !== null) return side.voice;
    const e = engines.find(x => x.id === side.engine);
    if ((block.match_previous && side.engine === "drama3") || (block.own_ref?.file && e?.clone !== "none")
      || (e && continues(e))) return null;
    return inherited || e?.presets[0]?.id;
  };
  const same = (a: Side, b: Side) => a.engine === b.engine && effectiveVoice(a) === effectiveVoice(b)
    && sameSpeechProfile(a.model_profile, b.model_profile);
  const initialSide = (engine: string): Side => ({ engine, voice: null,
    ...(engine === current && profile && !project.settings.one_voice && { model_profile: profile }) });
  const defaults = (): Side[] => {
    const local = engines.filter(supports).sort((a, b) => Number(b.id === current) - Number(a.id === current));
    const manual = local.map(e => initialSide(e.id));
    const empty = initialSide("");
    if (profile) return [engines.some(e => e.id === current) ? initialSide(current) : empty, empty];
    const candidates = local.flatMap(e => [initialSide(e.id), ...e.presets.map(p => ({ engine: e.id, voice: p.id }))])
      .filter(side => !issue(side));
    const first = candidates[0] ?? manual[0] ?? empty;
    const second = candidates.find(side => side.engine !== first.engine)
      ?? candidates.find(side => !same(first, side))
      ?? manual.find(side => side.engine !== first.engine);
    return [first, second ?? empty];
  };
  const shown = sides ?? defaults();
  const resolved = shown.map(side => engines.some(e => e.id === side.engine));
  const available = engines.some(supports);
  const general = profile && project.settings.one_voice ? t("modelSpeech.unsupported")
    : !catalog ? t("engineTable.loading")
    : !engines.length ? t("appleSetup.unavailable")
    : !available ? t("engineLanguage.unsupported", { engine: engines.map(e => e.name).join(", "), lang })
    : null;
  const issues = shown.map(issue);
  const blockedSide = issues.findIndex(Boolean);
  const blocker = general || issues[blockedSide]?.message || (same(shown[0], shown[1]) ? t("ab.same") : null);
  const target = general ? null : blockedSide >= 0 ? blockedSide : blocker ? 1 : referenceError?.index;
  const targetEngine = target == null ? undefined : engines.find(e => e.id === shown[target].engine);
  const cam = useMatCam(targetEngine?.id === MAT3);
  const canSwitch = engines.some(e => e.id !== targetEngine?.id && supports(e));
  const profileConflict = target != null && issues[target]?.field === "profile";
  let field = target == null ? null : issues[target]?.field ?? "voice";
  if (profileConflict && !languageControl) field = canSwitch ? "engine" : null;
  if (target != null && field === "voice" && targetEngine && (targetEngine.clone === "none" || targetEngine.id === MAT3)) {
    const options = targetEngine.id === MAT3
      ? library.listing?.voices.filter(v => cam?.ready && matReady(targetEngine) && matWav(v)).map(v => v.name)
      : targetEngine.presets.map(p => p.id);
    const distinct = (voice: string | null) => {
      const alternative = { ...shown[target], voice };
      return !issue(alternative) && !same(shown[1 - target], alternative);
    };
    if (!distinct(null) && !options?.some(distinct)) field = canSwitch ? "engine" : null;
  }
  const reason = blocker || (referenceError && t(referenceError.key === "speech.engineNeedsLibraryVoice"
    ? "r34blind.missing" : referenceError.key));
  const targetControl = () => {
    const side = dialog.current?.querySelector(`[data-side="${target}"]`);
    if (!side || !field) return null;
    if (field === "profile") return languageControl;
    return side.querySelector<HTMLElement>(field === "engine" ? "select" : '[role="combobox"]');
  };
  useLayoutEffect(() => {
    const control = targetControl();
    if (!control) return;
    const description = control.getAttribute("aria-describedby");
    control.setAttribute("aria-describedby", description ? `${description} ${reasonId}` : reasonId);
    return () => {
      if (description) control.setAttribute("aria-describedby", description);
      else control.removeAttribute("aria-describedby");
    };
  });
  const setSide = (i: number, change: Partial<Side>) => {
    if (change.voice && !catalog?.some(e => e.presets.some(p => p.id === change.voice))) library.reload();
    setProblem(null);
    setReferenceError(null);
    setSides(shown.map((s, k) => {
      if (k !== i) return s;
      if (!change.engine) return { ...s, ...change };
      const next = { ...initialSide(change.engine), voice: s.voice };
      if (issue(next)) next.voice = null;
      if (issue(next) && !next.model_profile) next.voice = engines.find(e => e.id === next.engine)?.presets[0]?.id ?? null;
      return next;
    }));
  };
  const made = pair?.sides;
  const recordings = made?.flatMap(side => block.takes.filter(take => take.n === side.take));
  const invalid = !made || vote ? null
    : !recordings || recordings.length !== 2 || recordings[0].file === recordings[1].file ||
      recordings.some((take, i) => !take.file?.trim() || take.n !== made[i].take || take.voice !== made[i].voice ||
        take.source !== "ab" || !take.comparison?.pair || take.comparison.pair !== recordings[0].comparison?.pair ||
        take.comparison.index !== i || take.comparison.side.engine !== made[i].engine ||
        !sameSpeechProfile(take.comparison.side.model_profile, shown[i].model_profile) ||
        take.comparison.side.voice !== shown[i].voice || take.comparison.side.take !== take.n)
      ? "incompletePair" : recordings.some(take => take.qc?.passed === false) ? "qualityFailed" : null;
  useLayoutEffect(() => {
    if (invalid) {
      // stop() pauses the preview player (setPlaying), same derived-state reset as the pair discard below.
      // eslint-disable-next-line react-hooks/set-state-in-effect
      stop();
      setPair(null);
      setProblem(invalid);
    }
  }, [invalid]);
  const run = async () => {
    if (locked.current || blocker || pair) return;
    locked.current = true;
    const { signal } = controller.current;
    setSides(shown);
    stop();
    setBusy(true);
    setProblem(null);
    setReferenceError(null);
    setVote(null);
    try {
      if (profiled) {
        const listing = await api.voices();
        if (signal.aborted) return;
        for (const [index, side] of shown.entries()) {
          if (!side.model_profile) continue;
          if (side.voice === null && !block.own_ref?.file && engines.some(e => e.id === side.engine && continues(e))) continue;
          const issue = !side.voice && block.own_ref?.file
            ? block.own_ref.text.trim() ? null : "speech.voiceTranscriptRequired"
            : referenceProblem(listing, side.voice ?? voiceOf(project, block));
          if (issue) { setReferenceError({ index, key: issue }); return; }
        }
      }
      const job = await speechApi.ab(pid, block.id, shown);
      if (signal.aborted) return;
      const result = await followJob(job.job_id, "synth", { signal });
      if (signal.aborted) return;
      const ready = confirmedPair(result, shown);
      await onReload();
      if (signal.aborted) return;
      if (!ready) { setProblem("incompletePair"); return; }
      if (ready.sides.some(side => side.check?.passed === false)) { setProblem("qualityFailed"); return; }
      setPair(ready);
      setOrder(blindOrder());
    } catch (e) {
      if (!signal.aborted) setProblem(conflict(e) ? "sourceChanged" : "pairFailed");
    } finally {
      if (!signal.aborted) { locked.current = false; setBusy(false); }
    }
  };
  const play = (side: number) => {
    if (locked.current || invalid || !recordings) return;
    if (playing === side) { stop(); return; }
    stop();
    setProblem(null);
    const take = recordings[side];
    const el = new Audio(speechApi.takeUrl(pid, take.file, null, undefined, null, project.settings.loudness));
    el.onended = () => { if (audio.current === el) stop(); };
    const failed = () => {
      if (audio.current !== el) return;
      stop();
      setProblem("playbackFailed");
    };
    el.onerror = failed;
    audio.current = el;
    setPlaying(side);
    void el.play().catch(failed);
  };
  const choose = async (picked: number | null) => {
    if (!pair || invalid || !recordings || locked.current || vote) return;
    locked.current = true;
    const { signal } = controller.current;
    stop();
    setBusy(true);
    setProblem(null);
    try {
      const reply = await decide(pid, pair.comparison_token, picked === null ? "tie" : picked === 0 ? "a" : "b");
      if (signal.aborted) return;
      if (reply.changed !== (picked !== null) || reply.active !== (picked === null ? block.active : pair.sides[picked].take)) {
        setPair(null);
        setProblem("voteFailed");
      } else setVote({ picked, recordings });
    } catch (e) {
      if (signal.aborted) return;
      setPair(null);
      setProblem(conflict(e) ? "expiredPair" : "voteFailed");
    }
    try {
      await onReload();
    } catch {
      if (!signal.aborted) setProblem("sourceChanged");
    } finally {
      if (!signal.aborted) { locked.current = false; setBusy(false); }
    }
  };
  const tally = useMemo(() => {
    const wins = new Map<string, number>();
    let ties = 0;
    for (const b of project.chapters.flatMap((c) => c.blocks)) {
      for (const v of b.ab ?? []) {
        if (v.picked === null) ties += 1;
        else { const e = v.sides[v.picked]?.engine; if (e) wins.set(e, (wins.get(e) ?? 0) + 1); }
      }
    }
    return { wins: [...wins.entries()].sort((a, b) => b[1] - a[1]), ties };
  }, [project]);
  const pick = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]";
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade p-4" onClick={() => { if (!busy) close(); }}>
      <div ref={dialog} role="dialog" aria-modal="true" aria-labelledby="ab-title" onClick={(e) => e.stopPropagation()} className="w-[min(94vw,600px)] max-h-[88vh] overflow-y-auto rounded-xl glass-panel anim-pop p-5 space-y-3">
        <div className="flex items-center gap-2">
          <h2 id="ab-title" className="font-semibold flex items-center gap-2"><Scale size={16} className="text-[var(--color-accent)]" />{t("ab.title")}</h2>
          <button onClick={close} disabled={busy} className="ml-auto p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("a11y.close"))}><X size={16} /></button>
        </div>
        <p className="text-[12px] text-[var(--color-muted)] leading-relaxed">{t("ab.hint")}</p>
        <p className="text-[12px] rounded-md bg-[var(--color-surface-2)] px-2 py-1.5 line-clamp-3">{block.text}</p>
        {!made && (
          <>
            <div className="grid gap-3 sm:grid-cols-2">
              {shown.map((s, i) => (
                <fieldset disabled={busy || !available} key={i} data-side={i} ref={profileConflict && target === i ? watchProfile : undefined} className="min-w-0 wrap-anywhere space-y-1.5 rounded-lg border border-[var(--color-border)] p-2.5">
                  <legend className="px-1 text-[11px] text-[var(--color-muted)]">{t("ab.engineN", { n: number(i + 1) })}</legend>
                  <select disabled={!available} value={resolved[i] ? s.engine : ""} onChange={(e) => setSide(i, { engine: e.target.value })} aria-label={t("ab.engineN", { n: number(i + 1) })} className={pick}>
                    {!resolved[i] && <option value="" disabled>{available ? t("appleSetup.choose") : t("r34blind.noChoice")}</option>}
                    {engines.map((e) => <option key={e.id} value={e.id} disabled={!supports(e)}>{e.name}</option>)}
                  </select>
                  {resolved[i] && <>
                    <span className="block text-[11px] text-muted">{t("ab.voiceN", { n: number(i + 1) })}</span>
                    <VoicePicker engine={s.engine} value={s.voice} onChange={(v) => setSide(i, { voice: v })} inherit={t("ab.voiceAsBlock")} label={t("ab.voiceN", { n: number(i + 1) })} className={pick} />
                  </>}
                  {resolved[i] && s.engine === "audio8" && !project.settings.one_voice && <ModelSpeechProfile value={s.model_profile}
                    lang={block.lang || project.settings.lang} required={!!profile}
                    onChange={model_profile => setSide(i, { model_profile })} />}
                </fieldset>
              ))}
            </div>
            {reason && <div className="flex flex-wrap items-center gap-2 text-xs wrap-anywhere">
              <p id={reasonId} role="alert" className="text-warn">{reason}</p>
              {target != null && field && <button type="button" disabled={busy} onClick={() => targetControl()?.focus()}
                className="text-accent underline focus-visible:outline-accent">
                {t(field === "engine" ? "r34blind.engine" : field === "profile" ? "r34blind.profile" : "r34blind.voice",
                  { n: number(target + 1) })}
              </button>}
            </div>}
            <button onClick={() => void run()} disabled={busy || !!blocker} aria-describedby={reason ? reasonId : undefined} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
              {busy ? <Loader2 size={14} className="animate-spin" /> : <Scale size={14} />}
              {busy ? t("enginePairUi.waitingBoth") : error === "expiredPair" || error === "sourceChanged" ? t("enginePairUi.refreshPair") : t("ab.make")}
            </button>
          </>
        )}
        {made && !vote && (
          <>
            <div className="grid gap-2 sm:grid-cols-2">
              {order.map((side, k) => (
                <button key={side} disabled={busy} onClick={() => play(side)}
                  {...named(t(playing === side ? "enginePairUi.pauseVariant" : "enginePairUi.playVariant", { n: number(k + 1) }))}
                  className="inline-flex items-center justify-center gap-2 px-4 py-3 rounded-lg border border-[var(--color-border)] hover:border-[var(--color-accent)] text-[13px] font-medium">
                  {playing === side ? <Pause size={15} /> : <Play size={15} />}{t("ab.variant", { n: number(k + 1) })}
                </button>
              ))}
            </div>
            <div className="flex flex-wrap gap-2">
              {order.map((side, k) => <button key={side} disabled={busy} onClick={() => void choose(side)} className="px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold">{t("ab.better", { n: number(k + 1) })}</button>)}
              <button disabled={busy} onClick={() => void choose(null)} className="px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)]">{t("ab.tie")}</button>
            </div>
          </>
        )}
        {made && vote && (
          <div className="space-y-1.5 text-[12px]" aria-live="polite">
            {order.map((side, k) => {
              const take = vote.recordings[side];
              const voice = describe(made[side].voice, take);
              const kind = take.origin?.voice?.kind;
              const n = number(k + 1);
              return (
                <div key={side} className={vote.picked === side ? "font-semibold" : "text-[var(--color-muted)]"}>
                  <p>{t("ab.reveal", { n, engine: name(made[side].engine), voice })}</p>
                  <p>{t("enginePairUi.actualTake", { n, take: number(made[side].take) })}</p>
                  <p>{kind === "preset" || kind === "no_reference" ? t("enginePairUi.noReference")
                    : take.matched_audio || made[side].voice.startsWith("ref:") || kind === "own_ref" || kind === "continuation" || (kind === "library" && made[side].voice)
                      ? t("enginePairUi.actualReference", { name: voice }) : t("enginePairUi.unavailableHistory")}</p>
                </div>
              );
            })}
            <p>{vote.picked === null ? t("ab.keptTie") : t("ab.kept", { engine: name(made[vote.picked].engine) })}</p>
            <button disabled={busy} onClick={() => { setPair(null); setVote(null); setProblem(null); }} className="px-3 py-1.5 rounded-lg border border-[var(--color-border)] hover:border-[var(--color-accent)]">{t("ab.again")}</button>
          </div>
        )}
        {error && (made || !blocker) && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{t(`enginePairUi.${error}`)}</p>}
        {(!made || vote) && (tally.wins.length > 0 || tally.ties > 0) && (
          <p className="text-[11px] text-[var(--color-muted)] border-t border-[var(--color-border)] pt-2">
            {t("ab.tally")} {[...tally.wins.map(([e, n]) => `${name(e)} — ${number(n)}`), tally.ties ? t("ab.ties", { n: number(tally.ties) }) : ""].filter(Boolean).join(" · ")}
          </p>
        )}
      </div>
    </div>
  );
}
