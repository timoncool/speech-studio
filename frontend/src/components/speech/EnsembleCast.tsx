import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, ApiError, projectRev } from "../../lib/api";
import { expired, review } from "../../lib/directorReview";
import { isCloudEngine, voiceName } from "../../lib/engines";
import { planAudition, renderAudition, scenesOf, validateResult, type Planned } from "../../lib/ensembleCast";
import { useEscapeLayer } from "../../lib/escape";
import { followJob } from "../../lib/followJob";
import { engineOf, speechApi, voiceOf, type EngineCaps, type SpeechProject } from "../../lib/speech";
import { errorText, useVoices, voiceLabel } from "../../lib/voices";

type Props = {
  pid: string; project: SpeechProject; engines: EngineCaps[] | null;
  flushStrict: () => Promise<void>; isCurrent: () => boolean;
  edit: (change: (project: SpeechProject) => SpeechProject) => void;
  onError: (message: string) => void;
};
type Pair = {
  snapshot: string; revision: number; original: Planned; draft: Planned;
  audio?: Map<string, string>[];
};
const button = "rounded-lg border border-[var(--color-border)] px-3 py-1.5 text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";

export default function EnsembleCast(props: Props) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  return <>
    <button ref={trigger} type="button" className={button} onClick={() => { trigger.current?.focus(); setOpen(true); }}>{t("idea01.title")}</button>
    {open && <AuditionDialog {...props} close={() => setOpen(false)} />}
  </>;
}

function AuditionDialog(props: Props & { close: () => void }) {
  const { pid, project, engines, close, onError } = props;
  const { t, i18n } = useTranslation();
  const number = (n: number) => n.toLocaleString(i18n.language);
  const { listing, error } = useVoices();
  const [selected, setSelected] = useState(new Set<string>());
  const [choices, setChoices] = useState(new Map<string, string>());
  const [pair, setPair] = useState<Pair>();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const [playing, setPlaying] = useState("");
  const dialog = useRef<HTMLDialogElement>(null);
  const latest = useRef(props);
  const request = useRef<AbortController | null>(null);
  const player = useRef<HTMLAudioElement | null>(null);
  const plannedProject = useRef<SpeechProject | null>(null);
  const stale = t("idea01.stale");

  function stop() {
    const audio = player.current;
    if (!audio) return;
    player.current = null;
    audio.onended = audio.onerror = null;
    audio.pause();
    setPlaying("");
  }
  function reset() {
    stop();
    request.current?.abort();
    request.current = null;
    plannedProject.current = null;
    setBusy(false);
    setPair(undefined);
    setProblem("");
  }
  useEscapeLayer(close);
  useLayoutEffect(() => {
    const modal = dialog.current!;
    modal.showModal();
    return () => {
      request.current?.abort();
      stop();
      modal.close();
    };
  }, []);
  useLayoutEffect(() => {
    latest.current = props;
    if (plannedProject.current && (plannedProject.current !== project || !props.isCurrent())) {
      reset();
      setProblem(stale);
    }
  });

  const scenes = scenesOf(project, selected);
  const blocks = project.chapters.flatMap(chapter => chapter.blocks);
  const byId = new Map(blocks.map(block => [block.id, block]));
  const roles = new Set<string>();
  const eligible = new Set<string>();
  const changed = new Set<string>();
  for (const block of blocks) {
    if (block.hidden || !selected.has(block.id)) continue;
    roles.add(block.speaker);
    if (block.voice || block.own_ref?.file || isCloudEngine(engineOf(project, block))
      || (block.lang && block.lang !== project.settings.lang && project.settings.lang_voices?.[block.lang])) continue;
    eligible.add(block.speaker);
    const voice = choices.get(block.speaker);
    if (voice && voice !== voiceOf(project, block)) changed.add(block.id);
  }
  const cast = Object.fromEntries([...choices].filter(([role, voice]) =>
    eligible.has(role) && voice !== (project.cast[role] || project.settings.voice)));
  const plans = pair ? [pair.original, pair.draft] : [];
  const unavailable = plans.flatMap(plan => plan.result.scenes.flatMap(scene => scene.items.filter(item => item.reason)));
  function explain(reason: string) {
    switch (reason) {
      case "paid_engine": return t("idea01.cloud");
      case "voice_overridden": return t("idea01.override");
      case "own_reference": return t("speech.ownRef");
      case "silent": return t("idea01.silent");
      case "unknown_engine": case "model_unavailable": return t("idea01.model");
      case "missing_reference": case "missing_continuation": case "invalid_continuation": return t("idea01.reference");
      case "missing_transcript": return t("speech.voiceTranscriptRequired");
      case "not_preset": case "invalid_voice": case "missing_voice": return t("idea01.voice");
      default: return reason;
    }
  }
  const seconds = plans.every(plan => plan.result.estimate_seconds !== undefined)
    ? number(plans.reduce((sum, plan) => sum + plan.result.estimate_seconds!, 0)) : t("idea01.unknown");

  async function run(action: "plan" | "render" | "apply") {
    if (request.current) return;
    stop();
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setBusy(true);
    setProblem("");
    let job: string | undefined;
    const cancel = () => {
      if (job) void api.cancelJob(job).catch(reason => onError(errorText(reason)));
      job = undefined;
    };
    signal.addEventListener("abort", cancel);
    try {
      await props.flushStrict();
      signal.throwIfAborted();
      const revision = projectRev(pid);
      const report = await review(pid, { ids: scenes.flatMap(scene => scene.block_ids) }, 10);
      const check = () => {
        signal.throwIfAborted();
        if (!latest.current.isCurrent() || !report.snapshot || report.revision !== revision || revision !== projectRev(pid)
          || (pair && (pair.snapshot !== report.snapshot || pair.revision !== revision))
          || (plannedProject.current && plannedProject.current !== latest.current.project)) throw new Error(stale);
      };
      check();
      if (action === "plan") {
        const current = latest.current.project;
        if (current !== project && (JSON.stringify(current.cast) !== JSON.stringify(project.cast)
          || JSON.stringify(current.settings) !== JSON.stringify(project.settings)
          || JSON.stringify(current.chapters) !== JSON.stringify(project.chapters))) throw new Error(stale);
        plannedProject.current = current;
        const { snapshot, revision } = report;
        // A includes the whole scene. B reuses A's files for unchanged lines:
        // rendering the same miss twice would invalidate the second plan's hit flags.
        const original = await planAudition(pid, snapshot, { scenes, cast: {} });
        check();
        const draft = await planAudition(pid, snapshot, { scenes: scenesOf(project, changed), cast });
        check();
        setPair({ original, draft, snapshot, revision });
      } else if (pair && action === "render") {
        const audio: Map<string, string>[] = [];
        for (const plan of plans) {
          const response = await renderAudition(pid, pair.snapshot, plan);
          job = response.job_id;
          if (!job || typeof job !== "string") throw new ApiError("invalid_response", "job_id");
          check();
          const result = await followJob(job, "synth", { signal });
          job = undefined;
          check();
          const items = validateResult(plan.input, result, plan.result.plan_id);
          const files = new Map(audio[0]);
          for (const item of items) files.set(item.block_id, item.file!);
          audio.push(files);
        }
        setPair({ ...pair, audio });
      } else if (pair?.audio && action === "apply") {
        latest.current.edit(draft => {
          draft.cast = { ...draft.cast, ...pair.draft.input.cast };
          return draft;
        });
        close();
      }
    } catch (cause) {
      cancel();
      if (!signal.aborted) {
        reset();
        setProblem(expired(cause) || (cause instanceof ApiError && cause.code === "plan_changed") ? stale : errorText(cause));
      }
    } finally {
      signal.removeEventListener("abort", cancel);
      if (!signal.aborted) {
        request.current = null;
        setBusy(false);
      }
    }
  }

  function play(index: number, side: number, label: string) {
    stop();
    if (!pair?.audio || !props.isCurrent() || projectRev(pid) !== pair.revision) {
      reset();
      setProblem(stale);
      return;
    }
    setProblem("");
    const files = pair.audio[side];
    let position = 0;
    const next = () => {
      stop();
      if (position === scenes[index].block_ids.length) return;
      const file = files.get(scenes[index].block_ids[position++])!;
      const audio = new Audio(speechApi.tryUrl(pid, file));
      player.current = audio;
      setPlaying(label);
      const fail = () => {
        if (player.current === audio) {
          stop();
          setProblem(t("idea01.audioError"));
        }
      };
      audio.onerror = fail;
      audio.onended = () => { if (player.current === audio) next(); };
      void audio.play().catch(fail);
    };
    next();
  }

  return <dialog ref={dialog} aria-labelledby="ensemble-title" data-mcp-secret="ensemble"
    onCancel={event => { event.preventDefault(); close(); }}
    className="m-auto w-[min(94vw,680px)] max-h-[90dvh] overflow-y-auto rounded-xl glass-panel text-[var(--color-text)] backdrop:bg-[var(--scrim)]">
    <div className="space-y-3 p-4 text-[13px] wrap-anywhere">
      <h2 id="ensemble-title" className="font-semibold">{t("idea01.title")}</h2>
      <p>{t("idea01.hint")}</p>
      {project.settings.one_voice && <p role="alert">{t("speech.oneVoiceHint")}</p>}
      <div tabIndex={0} role="group" aria-label={t("idea01.scenes")} className="max-h-[30dvh] overflow-y-auto rounded-lg border border-[var(--color-border)] p-2">
        {project.chapters.map((chapter, index) => <fieldset key={chapter.id}>
          <legend className="font-semibold">{chapter.title || t("speech.chapter")} · {number(index + 1)}</legend>
          {chapter.blocks.map(block => {
            const engine = engineOf(project, block);
            const voice = voiceOf(project, block);
            const cloud = isCloudEngine(engine);
            return <label key={block.id} className="block py-1">
              <input type="checkbox" disabled={block.hidden} checked={selected.has(block.id)}
                onChange={event => {
                  reset();
                  const next = new Set(selected);
                  if (event.target.checked) next.add(block.id); else next.delete(block.id);
                  setSelected(next);
                }} /> {block.speaker} · {block.lang || project.settings.lang} · {engine} · {voice ? voiceName(voice, engines, engine) : t("speech.baseVoice")}
              {block.hidden && <span> · {t("idea01.hidden")}</span>}
              {cloud && <span> · {t("idea01.cloud")}</span>}
              {block.own_ref?.file && <span> · {t("speech.ownRef")}</span>}
              {(block.voice || (block.lang && block.lang !== project.settings.lang && project.settings.lang_voices?.[block.lang])) && <span> · {t("idea01.override")}</span>}
              <span className="block pl-5 text-[var(--color-muted)]">{block.text}</span>
            </label>;
          })}
        </fieldset>)}
      </div>
      {[...roles].map(role => {
        const engine = project.cast_engines?.[role] || project.settings.engine;
        const caps = engines?.find(entry => entry.id === engine);
        const current = project.cast[role] || project.settings.voice;
        return <label key={role} className="block">
          {role} · {current ? voiceName(current, engines, engine) : t("speech.baseVoice")}
          <select className="block w-full rounded-md bg-[var(--color-surface-2)] p-2" aria-label={t("speech.voiceFor", { speaker: role })}
            disabled={!eligible.has(role) || !!project.settings.one_voice}
            value={choices.get(role) || ""} onChange={event => {
              reset();
              const next = new Map(choices);
              if (event.target.value) next.set(role, event.target.value); else next.delete(role);
              setChoices(next);
            }}>
            <option value="">{t("idea01.keep")}</option>
            {caps?.presets.map(p => <option key={p.id} value={p.id}>{p.name} · {p.native}</option>)}
            {caps?.clone !== "none" && listing?.voices.map(v => <option key={v.name} value={v.name}>{voiceLabel(v)} · {v.card.lang}</option>)}
          </select>
        </label>;
      })}
      {error && <p role="alert">{error}</p>}
      {pair && <>
        <p role="status">{t("idea01.summary", { n: number(plans.reduce((sum, plan) => sum + plan.result.missing, 0)), seconds })}</p>
        {unavailable.map((item, i) => <p key={i} role="alert">{byId.get(item.block_id)!.speaker} · {t("idea01.unavailable", { reason: explain(item.reason!) })}</p>)}
        {pair.audio && scenes.map((scene, i) => <div key={scene.block_ids[0]} className="flex flex-wrap items-center gap-2">
          {t("idea01.scene", { n: number(i + 1) })}
          {[t("idea01.original"), t("idea01.draft")].map((label, side) =>
            <button key={side} type="button" disabled={busy} className={button} onClick={() => play(i, side, label)}>{label}</button>)}
        </div>)}
      </>}
      <div className="sticky bottom-0 space-y-2 bg-[var(--color-surface)] py-2">
        {problem && <p role="alert" className="text-[var(--color-warn)]">{problem}</p>}
        {busy && <p role="status">{t("status.working")}</p>}
        <div className="flex flex-wrap gap-2">
          <button type="button" className={button} onClick={close}>{t("common.cancel")}</button>
          {playing && <button type="button" className={button} onClick={stop}>{playing} · {t("speech.stop")}</button>}
          {!pair ? <button type="button" className={button} disabled={busy || !changed.size || !!project.settings.one_voice}
            onClick={() => void run("plan")}>{t("idea01.plan")}</button>
            : pair.audio ? <button type="button" className={button} disabled={busy} onClick={() => void run("apply")}>{t("idea01.apply")}</button>
            : <button type="button" className={button} disabled={busy || !!unavailable.length} onClick={() => void run("render")}>{t("idea01.render")}</button>}
        </div>
      </div>
    </div>
  </dialog>;
}
