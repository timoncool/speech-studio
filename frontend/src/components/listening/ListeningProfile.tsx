import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, ApiError, type EngineRoute, type VoiceEntry } from "../../lib/api";
import { listenApi, recognitionGeneration, type ListenEngine, type ListenProject, type ListenSelection, type ListenTask, type PairScore, type Start, type VadPreview } from "../../lib/listen";
import { followJob } from "../../lib/followJob";
import { errorText, libraryVoiceName } from "../../lib/voices";
import { asrLanguageChoices } from "../../lib/asrLanguageChoices";
import Hint from "../Hint";
import ProfileSlot from "../ProfileSlot";
import { useEscapeLayer } from "../../lib/escape";
import { resolveProfile, validValue, type ModelRoute } from "../../lib/modelRoutes";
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

function profileRow(row: EngineRoute): row is EngineRoute & ModelRoute {
  return "profile_stage" in row && row.profile_stage === "asr" && "profile_slug" in row
    && typeof row.profile_slug === "string" && "engine" in row && typeof row.engine === "string"
    && Array.isArray(row.packages) && row.mode === "offline";
}

function reasonFor(row: EngineRoute, rows: EngineRoute[]) {
  if (("schema" in row && row.schema !== 1) || (("profile_stage" in row || "profile_slug" in row) && !profileRow(row))
    || rows.filter(r => r.route_id === row.route_id).length !== 1) return "unsupported";
  return unavailable(row);
}

export default function ListeningProfile({ value, onChange, routes, disabled, project, actions }: Props) {
  const { t } = useTranslation();
  const { engine, lang, profiles } = value;
  const { rows, legacy, invalid, error } = routes;
  const languages = asrLanguageChoices(rows, profiles?.asr?.route_id);
  const supported = languages.includes(lang);
  const paired = rows.filter(row => row.task === "paired" && !reasonFor(row, rows));
  const profileRows: ModelRoute[] = rows.filter(profileRow);
  const stale = tasks.some(task => {
    const chosen = profiles?.[task];
    return chosen && !rows.some(r => r.task === task && r.route_id === chosen.route_id && !reasonFor(r, rows));
  });
  const vad = profiles?.vad?.route_id;
  const timings = new Set(project?.lines.map(line => line.timing ?? (line.approx ? "approx" : "unknown")));
  const choose = (task: ListenTask, id: string) => {
    const row = rows.find(row => row.task === task && row.route_id === id);
    if (row ? reasonFor(row, rows) : id && (task !== "asr" || !legacy.includes(id as ListenEngine))) return;
    const next = { ...profiles };
    if (row) {
      const selected: ListenSelection = {
        route_id: id, targetId: row.requestedTargetId || row.plannedTargetId || undefined,
      };
      if (profileRow(row)) {
        const profile: ModelRoute = row;
        const pkg = profile.packages.find(p => p.selected && p.installed);
        const binding = pkg && resolveProfile(profileRows, profile, pkg, "asr");
        if (pkg && binding) {
          for (const scope of ["session", "request"] as const) {
            const fields = pkg[scope];
            if (!fields) continue;
            if (Object.entries(fields).some(([key, value]) => !Object.hasOwn(binding.rules[scope], key)
              || !validValue(binding.rules[scope][key], value))) return;
            selected[scope] = { ...fields };
          }
        }
      }
      next[task] = selected;
    } else delete next[task];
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
              const reason = reasonFor(row, rows);
              return <option key={row.route_id} value={row.route_id} disabled={!!reason}>
                {[row.model, "engine" in row && row.engine, row.planned_backend, reason].filter(Boolean).join(" · ")}
              </option>;
            })}
          </select>
          {!options.some(row => !reasonFor(row, rows)) && !asr && <span>{t("modelAsr.absent")}</span>}
        </label>;
      })}
      <label className="min-w-0 space-y-1">{t("speech.lang")} <Hint text={t("hint.listenLang")} />
        <select className={field} aria-label={t("speech.lang")} aria-invalid={!supported} value={supported ? lang : ""} onChange={e => {
          if (languages.includes(e.target.value)) onChange({ engine, profiles, lang: e.target.value });
        }}>
          {!supported && <option disabled value="">{lang === "auto" ? t("speech.langAuto") : lang}</option>}
          {languages.map(code => <option key={code} value={code}>{code === "auto" ? t("speech.langAuto") : code.toUpperCase()}</option>)}
        </select>
        {!supported && <span role="alert" className="text-warn">{t("asrLanguageChoices.unsupported")}</span>}
      </label>
    </div>
    {tasks.map(task => {
      const selected = profiles?.[task];
      if (!selected) return null;
      const row = profileRows.find(r => r.task === task && r.route_id === selected.route_id);
      if (!row) return null;
      const pkg = row.packages.find(p => p.selected && p.installed);
      if (row.selectedReleaseId && row.selectedReleaseId !== row.release_id)
        return <p key={task} role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
      const binding = pkg && !stale ? resolveProfile(profileRows, row, pkg, "asr") : null;
      return <ProfileSlot key={JSON.stringify([task, row.route_id, row.generation, row.revision])}
        allowed={!disabled && !invalid && !stale} binding={binding}
        values={{ ...selected, session: selected.session ?? {}, request: selected.request ?? {} }}
        onChange={next => onChange({ engine, lang, profiles: { ...profiles, [task]: { ...selected, ...next } } })} />;
    })}
    {project && !profiles?.asr && legacy.includes(engine) && <p>{t(`listen.engineHint_${engine || "default"}`)}</p>}
    {timings.size > 0 && <p>{t("modelAsr.timing")} {[...timings].map(kind => t(`modelAsr.${kind}`)).join(" · ")}</p>}
    {project?.settings.speakers === 1 && profiles?.diar && <p role="alert" className="text-warn">{t("modelAsr.single")}</p>}
    {(error || invalid || stale) && <p role="alert" className="text-warn break-words">{error || t("modelAsr.missing")}{" "}
      <button className={button} onClick={routes.refresh}>{t("url.retry")}</button></p>}
    {actions && project && !invalid && !stale && (vad || paired.length > 0) &&
      <RecordingTools key={JSON.stringify([actions.pid, actions.rev, project.source, project.created, recognitionGeneration(project), value, project.speakers, paired, profileRows])}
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
  const cancelled = useRef(false);
  const activeJob = useRef<string | null>(null);
  const previewButton = useRef<HTMLButtonElement>(null);
  const pairButton = useRef<HTMLButtonElement>(null);
  const restore = useRef<HTMLButtonElement | null>(null);
  const stopPlayback = () => {
    if (playing.current) actions.pause();
    playing.current = false;
  };
  const cancel = async () => {
    cancelled.current = true;
    stopPlayback();
    setPreview(undefined);
    setScore(undefined);
    setError(undefined);
    if (!pending.current) restore.current?.focus();
    if (!activeJob.current) return;
    try {
      await api.cancelJob(activeJob.current);
    } catch (reason) {
      if (mounted.current) setError(errorText(reason));
    }
  };
  useEscapeLayer(() => void cancel(), busy || !!preview, false);
  useLayoutEffect(() => {
    if (!busy && cancelled.current) restore.current?.focus();
  }, [busy]);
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
  const current = () => mounted.current && actions.current() && !cancelled.current;
  const run = async (operation: "vad_preview" | "transcribe_ranges" | "paired") => {
    if (pending.current || rev === undefined || !mounted.current || !actions.current()) return;
    cancelled.current = false;
    restore.current = operation === "paired" ? pairButton.current : previewButton.current;
    stopPlayback();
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
        if (!paired.some(r => r.route_id === route) || !Object.hasOwn(project.speakers, speaker)
          || !voices?.some(v => v.name === voice)) throw new ApiError("invalid_response", operation);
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
      if (cancelled.current) {
        activeJob.current = job_id;
        await cancel();
        return;
      }
      if (!current()) return;
      activeJob.current = job_id;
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
      activeJob.current = null;
      pending.current = false;
      if (mounted.current) setBusy(false);
    }
  };
  const format = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 3 });
  const ready = rev !== undefined && actions.current();
  const valid = preview?.segments.every(({ start_sample: start, end_sample: end }, i, all) =>
    Number.isSafeInteger(start) && Number.isSafeInteger(end) && start >= (i ? all[i - 1].end_sample : 0)
      && end > start && end <= preview.frames);
  return <>
    {!ready && <p>{t("speech.changedElsewhere")}</p>}
    <fieldset className="space-y-2 min-w-0" disabled={busy || !ready}>
      {vad && <button ref={previewButton} className={button} onClick={() => void run("vad_preview")}>{t("modelAsr.preview")}</button>}
      {preview && (preview.segments.length ? <>
        <div className="flex flex-wrap gap-1 max-h-32 overflow-auto">
          {preview.segments.map((segment, index) => {
            const start = segment.start_sample / preview.rate;
            const end = segment.end_sample / preview.rate;
            return <div className="flex min-w-0 flex-wrap items-center gap-1" key={index}>
              {(["start_sample", "end_sample"] as const).map(bound => {
                const label = bound === "start_sample" ? t("voices.trimStart", { s: format.format(start) })
                  : t("voices.trimEnd", { s: format.format(end) });
                return <label key={bound} className="min-w-0 flex-1">{label}
                  <input type="number" className={field} min={0} max={preview.frames} step={1}
                    value={Number.isFinite(segment[bound]) ? segment[bound] : ""} aria-invalid={!valid}
                    onChange={e => {
                      stopPlayback();
                      const sample = e.currentTarget.valueAsNumber;
                      setPreview({ ...preview, segments: preview.segments.map((s, i) =>
                        i === index ? { ...s, [bound]: sample } : s) });
                    }} />
                </label>;
              })}
              <button className={button} disabled={!valid} onClick={() => {
                stopPlayback();
                playing.current = true;
                void actions.play(start, end).catch(reason => { if (current()) setError(errorText(reason)); });
              }}>{t("listen.play")} {format.format(start)} – {format.format(end)}</button>
            </div>;
          })}
        </div>
        {["fal", "openrouter"].includes(project.settings.engine)
          ? <p>{t("modelAsr.local")}</p>
          : <button disabled={!valid} className={button} onClick={() => void run("transcribe_ranges")}>{t("modelAsr.apply")}</button>}
      </> : <p>{t("modelAsr.empty")}</p>)}
      {canMatch && <>
        <select className={field} aria-label={t("modelAsr.pair")} value={route} onChange={e => { setRoute(e.target.value); setScore(undefined); }}>
          {paired.map(row => <option key={row.route_id} value={row.route_id}>
            {[row.model, "engine" in row && row.engine, row.planned_backend].filter(Boolean).join(" · ")}
          </option>)}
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
        <button ref={pairButton} className={button} disabled={!speaker || !voice} onClick={() => void run("paired")}>{t("modelAsr.pair")}</button>
        {score && <p role="status">{t("modelAsr.score", { score: format.format(score.score), threshold: format.format(score.threshold) })} · {score.calibration}</p>}
      </>}
    </fieldset>
    {(busy || preview) && <button className={button} onClick={() => void cancel()}>{t("jobs.cancel")}</button>}
    {error && <p role="alert" className="text-warn break-words">{error}</p>}
  </>;
}
