import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, ApiError, type EngineRoute, type VoiceEntry } from "../../lib/api";
import { listenApi, recognitionGeneration, type ListenEngine, type ListenProject, type ListenTask, type PairScore, type Start, type VadPreview } from "../../lib/listen";
import { followJob } from "../../lib/followJob";
import { errorText, libraryVoiceName } from "../../lib/voices";
import { LANG_CHOICES } from "../speech/langs";
import Hint from "../Hint";
import { tasks, unavailable, type useListeningRoutes } from "./engines";

export type RecordingActions = {
  pid: string; rev?: number; current: () => boolean; flushStrict: () => Promise<void>;
  trackJob: () => (id: string) => void; reload: () => void;
  play: (start: number, end: number) => Promise<void>; pause: () => void;
};
type Props = {
  value: Start; onChange: (value: Start) => void; routes: ReturnType<typeof useListeningRoutes>;
  disabled?: boolean; project?: ListenProject; actions?: RecordingActions;
};
const field = "block w-full min-w-0 rounded-md bg-surface-2 text-text border border-border px-2 py-1.5 focus:border-accent";
const button = "rounded-md border border-border px-2 py-1 text-text hover:border-accent disabled:opacity-50";

export default function ListeningProfile({ value, onChange, routes, disabled, project, actions }: Props) {
  const { t } = useTranslation();
  const { engine, lang, profiles } = value;
  const { rows, legacy, invalid, error } = routes;
  const paired = rows.filter(row => row.task === "paired" && !unavailable(row));
  const vad = profiles?.vad?.route_id;
  const timings = new Set(project?.lines.map(line => line.timing ?? (line.approx ? "approx" : "unknown")));
  const choose = (task: ListenTask, id: string) => {
    const row = rows.find(row => row.task === task && row.route_id === id);
    const next = { ...profiles };
    if (row) next[task] = { route_id: id, targetId: row.requestedTargetId || row.plannedTargetId || undefined };
    else delete next[task];
    onChange({ engine: task === "asr" ? row ? "" : id as ListenEngine : engine, lang,
      profiles: Object.values(next).some(Boolean) ? next : undefined });
  };
  return <fieldset disabled={disabled} className="min-w-0 space-y-2 text-xs text-muted disabled:opacity-60">
    <div className="grid gap-2 grid-cols-[repeat(auto-fit,minmax(min(100%,12rem),1fr))]">
      {tasks.map(task => {
        const asr = task === "asr";
        const options = rows.filter(row => row.task === task);
        const selected = profiles?.[task]?.route_id ?? (asr ? engine : "");
        const missing = selected && !options.some(row => row.route_id === selected) && !(asr && legacy.includes(engine) && !profiles?.asr);
        const label = asr ? t("listen.engine") : t(`modelAsr.${task}`);
        return <label key={task} className="min-w-0 space-y-1">
          {label} {asr && <Hint text={t("hint.listenEngine")} />}
          <select className={field} aria-label={label} value={selected} onChange={e => choose(task, e.target.value)}>
            {asr ? legacy.map(id => <option key={id} value={id}>{t(`listen.engine_${id || "default"}`)}</option>)
              : <option value="">{t("listen.engine_default")}</option>}
            {missing && <option disabled value={selected}>{selected}</option>}
            {options.map(row => {
              const reason = unavailable(row);
              return <option key={row.route_id} value={row.route_id} disabled={!!reason}>
                {[row.model, row.planned_backend, reason].filter(Boolean).join(" · ")}
              </option>;
            })}
          </select>
          {!options.some(row => !unavailable(row)) && !asr && <span>{t("modelAsr.absent")}</span>}
        </label>;
      })}
      <label className="min-w-0 space-y-1">{t("speech.lang")} <Hint text={t("hint.listenLang")} />
        <select className={field} aria-label={t("speech.lang")} value={lang} onChange={e => onChange({ engine, profiles, lang: e.target.value })}>
          {!LANG_CHOICES.some(code => code === lang) && <option value={lang}>{lang}</option>}
          {LANG_CHOICES.map(code => <option key={code} value={code}>{code === "auto" ? t("speech.langAuto") : code.toUpperCase()}</option>)}
        </select>
      </label>
    </div>
    {project && !profiles?.asr && legacy.includes(engine) && <p>{t(`listen.engineHint_${engine || "default"}`)}</p>}
    {timings.size > 0 && <p>{t("modelAsr.timing")} {[...timings].map(kind => t(`modelAsr.${kind}`)).join(" · ")}</p>}
    {project?.settings.speakers === 1 && profiles?.diar && <p role="alert" className="text-warn">{t("modelAsr.single")}</p>}
    {(error || invalid) && <p role="alert" className="text-warn break-words">{error || t("modelAsr.missing")}{" "}
      <button className={button} onClick={routes.refresh}>{t("url.retry")}</button></p>}
    {actions && project && !invalid && (vad || paired.length > 0) &&
      <RecordingTools key={JSON.stringify([actions.pid, actions.rev, project.source, project.created, recognitionGeneration(project), value, paired.map(r => r.route_id)])}
        actions={actions} project={project} vad={vad} paired={paired} />}
  </fieldset>;
}

function RecordingTools({ actions, project, vad, paired }: {
  actions: RecordingActions; project: ListenProject; vad?: string; paired: EngineRoute[];
}) {
  const { t, i18n } = useTranslation();
  const { pid, rev } = actions;
  const pause = useEffectEvent(() => actions.pause());
  const generation = recognitionGeneration(project);
  const [preview, setPreview] = useState<VadPreview>();
  const [voices, setVoices] = useState<VoiceEntry[]>();
  const [speaker, setSpeaker] = useState("");
  const [voice, setVoice] = useState("");
  const [route, setRoute] = useState(paired[0]?.route_id);
  const [score, setScore] = useState<PairScore>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const mounted = useRef(false);
  const playing = useRef(false);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; if (playing.current) pause(); };
  }, []);
  const canMatch = paired.length > 0 && Object.keys(project.speakers).length > 0;
  useEffect(() => {
    if (!canMatch) return;
    let active = true;
    api.voices().then(list => {
      if (active) setVoices(list.voices.filter(v => v.audio && ["own", "permitted", "public"].includes(v.card.consent)));
    }).catch(reason => { if (active) setError(errorText(reason)); });
    return () => { active = false; };
  }, [canMatch]);
  const current = () => mounted.current && actions.current();
  const run = async (operation: "vad_preview" | "transcribe_ranges" | "paired") => {
    if (pending.current || rev === undefined || !current()) return;
    pending.current = true;
    setBusy(true);
    setError(undefined);
    setScore(undefined);
    setPreview(undefined);
    try {
      await actions.flushStrict();
      if (!current()) return;
      const base = { rev, recognition_generation: generation };
      if (operation === "paired") {
        const result = await listenApi.speakersMatch(pid, { ...base, speaker, reference_voice: voice, route_id: route });
        if (result.route_id !== route || result.speaker !== speaker || result.reference_voice !== voice || !Number.isFinite(result.score)
          || !Number.isFinite(result.threshold) || !result.calibration) throw new ApiError("invalid_response", operation);
        if (current()) setScore(result);
        return;
      }
      if (!vad) return;
      const track = actions.trackJob();
      const request = { ...base, route_id: vad };
      const { job_id } = await listenApi.transcribe(pid, operation === "vad_preview" ? { ...request, operation } : {
        ...request, operation, source_version: preview!.source_version, rate: preview!.rate, frames: preview!.frames, segments: preview!.segments,
      });
      if (!current()) return;
      if (operation === "transcribe_ranges") track(job_id);
      const result = await followJob(job_id, "analyze", { pid, isCurrent: current });
      if (!current()) return;
      if (operation === "transcribe_ranges") {
        const done = result as { pid: string; recognition_generation: number };
        if (done.pid !== pid || done.recognition_generation !== generation + 1) throw new ApiError("invalid_response", operation);
        actions.reload();
        return;
      }
      const data = result as VadPreview;
      if (data.project_id !== pid || data.rev !== rev || data.recognition_generation !== generation || data.route_id !== vad
        || typeof data.source_version !== "string" || !data.source_version || !Number.isSafeInteger(data.rate) || data.rate <= 0
        || !Number.isSafeInteger(data.frames) || data.frames < 0 || !Array.isArray(data.segments)
        || data.segments.some(({ start_sample: start, end_sample: end }, i, all) =>
          !Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < (i ? all[i - 1].end_sample : 0)
          || end <= start || end > data.frames)) throw new ApiError("invalid_response", operation);
      setPreview(data);
    } catch (reason) {
      if (current()) {
        setError(errorText(reason));
        if (reason instanceof ApiError && reason.code === "project_changed") actions.reload();
      }
    } finally {
      pending.current = false;
      if (mounted.current) setBusy(false);
    }
  };
  const format = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 3 });
  const ready = rev !== undefined && actions.current();
  return <>
    {!ready && <p>{t("speech.changedElsewhere")}</p>}
    <fieldset className="space-y-2 min-w-0" disabled={busy || !ready}>
      {vad && <button className={button} onClick={() => void run("vad_preview")}>{t("modelAsr.preview")}</button>}
      {preview && (preview.segments.length ? <>
        <div className="flex flex-wrap gap-1 max-h-32 overflow-auto">
          {preview.segments.map(segment => {
            const start = segment.start_sample / preview.rate;
            const end = segment.end_sample / preview.rate;
            return <button className={button} key={segment.start_sample} onClick={() => {
              playing.current = true;
              void actions.play(start, end).catch(reason => { if (current()) setError(errorText(reason)); });
            }}>{t("listen.play")} {format.format(start)} – {format.format(end)}</button>;
          })}
        </div>
        {["fal", "openrouter"].includes(project.settings.engine)
          ? <p>{t("modelAsr.local")}</p>
          : <button className={button} onClick={() => void run("transcribe_ranges")}>{t("modelAsr.apply")}</button>}
      </> : <p>{t("modelAsr.empty")}</p>)}
      {canMatch && <>
        <select className={field} aria-label={t("modelAsr.pair")} value={route} onChange={e => { setRoute(e.target.value); setScore(undefined); }}>
          {paired.map(row => <option key={row.route_id} value={row.route_id}>{row.model}</option>)}
        </select>
        <select className={field} aria-label={t("listen.speakerName")} value={speaker} onChange={e => { setSpeaker(e.target.value); setScore(undefined); }}>
          <option value="">{t("listen.speakerName")}</option>
          {Object.entries(project.speakers).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
        </select>
        <select className={field} aria-label={t("modelAsr.voice")} value={voice} onChange={e => { setVoice(e.target.value); setScore(undefined); }}>
          <option value="">{t("modelAsr.voice")}</option>
          {voices?.map(v => <option key={v.name} value={v.name}>{libraryVoiceName(v.name)}</option>)}
        </select>
        {voices?.length === 0 && <p>{t("modelAsr.absent")}</p>}
        <button className={button} disabled={!speaker || !voice} onClick={() => void run("paired")}>{t("modelAsr.pair")}</button>
        {score && <p role="status">{t("modelAsr.score", { score: format.format(score.score), threshold: format.format(score.threshold) })} · {score.calibration}</p>}
      </>}
    </fieldset>
    {error && <p role="alert" className="text-warn break-words">{error}</p>}
  </>;
}
