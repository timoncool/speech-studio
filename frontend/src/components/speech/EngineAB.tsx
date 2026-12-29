import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2, Pause, Play, Scale, X } from "lucide-react";
import { confirmedPair, engineOf, speechApi, voiceOf, type AbPair, type Block, type SpeechProject, type Take } from "../../lib/speech";
import { isCloudEngine, useEngines } from "../../lib/engines";
import { decide } from "../../lib/directorReview";
import { ApiError } from "../../lib/api";
import { followJob } from "../../lib/followJob";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import VoicePicker from "./VoicePicker";

type Side = { engine: string; voice: string | null };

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
  return <Comparison key={JSON.stringify([props.pid, props.block.id])} {...props} />;
}

type Problem = "incompletePair" | "qualityFailed" | "sourceChanged" | "expiredPair" | "playbackFailed" | "voteFailed" | "pairFailed";
const conflict = (e: unknown) => e instanceof ApiError && ["project_changed", "http_409"].includes(e.code);

function Comparison({ pid, project, block, onReload, onClose }: Props) {
  const { t, i18n } = useTranslation();
  const number = new Intl.NumberFormat(i18n.language).format;
  const engines = useEngines()?.filter(e => !isCloudEngine(e.id) && !e.unavailable) || [];
  const current = engineOf(project, block);
  const [sides, setSides] = useState<Side[] | null>(null);
  const [pair, setPair] = useState<AbPair | null>(null);
  const [order, setOrder] = useState<number[]>([0, 1]);
  const [vote, setVote] = useState<{ picked: number | null; recordings: Take[] } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setProblem] = useState<Problem | null>(null);
  const locked = useRef(false);
  const controller = useRef(new AbortController());
  const dialog = useRef<HTMLDivElement>(null);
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
  const fits = (engineId: string, voice: string | null) => {
    const e = engines.find((x) => x.id === engineId);
    const v = voice ?? voiceOf(project, block);
    const lang = block.lang || project.settings.lang;
    if (!e || e.languages.length && lang !== "auto" && !e.languages.includes(lang)) return false;
    if (voice === null && ((block.match_previous && engineId === "drama3") || (block.own_ref?.file && e.clone !== "none"))) return true;
    const preset = !!v && e.presets.some((p) => p.id === v);
    const library = !!v && !engines.some((x) => x.presets.some((p) => p.id === v));
    return preset || (library && e.clone !== "none") || (!v && !e.needs_voice);
  };
  const shown: Side[] = sides ?? [{ engine: current, voice: null }, { engine: engines.find((e) => e.id !== current && fits(e.id, null))?.id ?? current, voice: null }];
  const unfit = shown.filter((s) => !fits(s.engine, s.voice));
  const setSide = (i: number, change: Partial<Side>) => setSides(shown.map((s, k) => {
    if (k !== i) return s;
    const next = { ...s, ...change };
    if (change.engine && !fits(next.engine, next.voice)) next.voice = engines.find((e) => e.id === next.engine)?.presets[0]?.id ?? null;
    return next;
  }));
  const made = pair?.sides;
  const recordings = made?.flatMap(side => block.takes.filter(take => take.n === side.take));
  const invalid = !made || vote ? null
    : !recordings || recordings.length !== 2 || recordings[0].file === recordings[1].file ||
      recordings.some((take, i) => !take.file?.trim() || take.n !== made[i].take || take.voice !== made[i].voice ||
        take.source !== "ab" || !take.comparison?.pair || take.comparison.pair !== recordings[0].comparison?.pair ||
        take.comparison.index !== i || take.comparison.side.engine !== made[i].engine ||
        take.comparison.side.voice !== shown[i].voice || take.comparison.side.take !== take.n)
      ? "incompletePair" : recordings.some(take => take.qc?.passed === false) ? "qualityFailed" : null;
  useLayoutEffect(() => {
    if (invalid) {
      // stop() pauses the preview player (setPlaying), same derived-state reset as the pair discard below.
      // eslint-disable-next-line react-hooks/set-state-in-effect
      stop();
      // The pair can only be validated after takes render; discarding a stale pair is the derived-state reset.
      // eslint-disable-next-line react-hooks/set-state-in-effect
      setPair(null);
      // eslint-disable-next-line react-hooks/set-state-in-effect
      setProblem(invalid);
    }
  }, [invalid]);
  const run = async () => {
    if (locked.current || unfit.length || pair) return;
    locked.current = true;
    const { signal } = controller.current;
    setSides(shown);
    stop();
    setBusy(true);
    setProblem(null);
    setVote(null);
    try {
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
      locked.current = false;
      if (!signal.aborted) setBusy(false);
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
      locked.current = false;
      if (!signal.aborted) setBusy(false);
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
                <fieldset disabled={busy} key={i} className="space-y-1.5 rounded-lg border border-[var(--color-border)] p-2.5">
                  <legend className="px-1 text-[11px] text-[var(--color-muted)]">{t("ab.engineN", { n: number(i + 1) })}</legend>
                  <select value={s.engine} onChange={(e) => setSide(i, { engine: e.target.value })} aria-label={t("ab.engineN", { n: number(i + 1) })} className={pick}>
                    {engines.map((e) => <option key={e.id} value={e.id}>{e.name}</option>)}
                  </select>
                  <VoicePicker engine={s.engine} value={s.voice} onChange={(v) => setSide(i, { voice: v })} inherit={t("ab.voiceAsBlock")} label={t("ab.voiceN", { n: number(i + 1) })} className={pick} />
                </fieldset>
              ))}
            </div>
            {shown[0].engine === shown[1].engine && shown[0].voice === shown[1].voice && <p className="text-[12px] text-[var(--color-warn)]">{t("ab.same")}</p>}
            {unfit.map((s, i) => <p key={i} className="text-[12px] text-[var(--color-warn)]">{t("ab.needsVoice", { engine: name(s.engine) })}</p>)}
            <button onClick={() => void run()} disabled={busy || !engines.length || unfit.length > 0} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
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
        {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{t(`enginePairUi.${error}`)}</p>}
        {(!made || vote) && (tally.wins.length > 0 || tally.ties > 0) && (
          <p className="text-[11px] text-[var(--color-muted)] border-t border-[var(--color-border)] pt-2">
            {t("ab.tally")} {[...tally.wins.map(([e, n]) => `${name(e)} — ${number(n)}`), tally.ties ? t("ab.ties", { n: number(tally.ties) }) : ""].filter(Boolean).join(" · ")}
          </p>
        )}
      </div>
    </div>
  );
}
