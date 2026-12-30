import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import { api, ApiError, JobCancelledError, requestSetupDetails, SELECTION_CHANGED } from "../../lib/api";
import { instrumentIds } from "../../lib/listenProcess";
import { modelRoutes, resolveProfile, targetProblem, type ProfileBinding } from "../../lib/modelRoutes";
import ProfileSlot from "../ProfileSlot";
import { useEscapeLayer } from "../../lib/escape";
import { listenApi, type DialogueSpeakers, type ListenProject } from "../../lib/listen";
import { copyProcess, currentBase, keepDialogue, keepRegion, previewAudio, processSelection, operationSlots, publishedWav,
  type DialogueOrder, type OperationSlot, type Interval, type Preview, type ProcessCopy } from "../../lib/listenProcess";
import RegionEffect from "./RegionEffect";
import type { Region } from "../../lib/regionEffect";
import { errorText } from "../../lib/voices";
import Hint from "../Hint";
import FileActions from "../speech/FileActions";
import { speechApi } from "../../lib/speech";

type Props = {
  pid: string; project: ListenProject; rev?: number; initial: Interval | null;
  limit: number; time: number; onClose: () => void;
  onCopy?: (pid: string) => void;
  region?: boolean;
};

const button = "rounded-lg border border-border px-3 py-1.5 hover:border-accent disabled:opacity-40 focus-visible:outline-accent";

type Draft = { model: string; overlaps: Record<string, number> };
const drafts = new WeakMap<ListenProject, Draft>();

export default function ProcessPreview({ pid, project, rev, initial, limit, time, onClose, onCopy, region = !!onCopy }: Props) {
  const { t, i18n } = useTranslation();
  const dialog = useRef<HTMLDialogElement>(null);
  const [base] = useState({ pid, project, rev });
  const [copy, setCopy] = useState<ProcessCopy & { previewId: string }>();
  const saved = useRef<HTMLParagraphElement>(null);
  useLayoutEffect(() => { if (copy) saved.current?.focus(); }, [copy]);
  const [pending, setPending] = useState(false);
  const copying = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => copying.current?.abort(), [pid, project, rev]);
  const published = publishedWav(pid, project);
  const [start, setStart] = useState(initial ? String(Math.max(0, initial.start)) : "");
  const [end, setEnd] = useState(initial ? String(Math.min(initial.end, limit)) : "");
  const [cursor, setCursor] = useState(time);
  const [options, setOptions] = useState<(OperationSlot & { binding?: ProfileBinding; name: string })[]>([]);
  const [draft, setDraft] = useState<Draft>(() => drafts.get(project) ?? { model: "", overlaps: {} });
  const { model, overlaps } = draft;
  function update(next: Draft) {
    drafts.set(project, next);
    setDraft(next);
  }
  const [refresh, setRefresh] = useState(0);
  const [missingRelease, setMissingRelease] = useState(false);
  const [probeFailed, setProbeFailed] = useState(false);
  const option = options.find(item => item.model === model);
  const key = JSON.stringify([model, option?.profile?.release_id, option?.profile?.generation]);
  const slot = option?.profile ? { ...option, profile: { ...option.profile, selection: {
    ...option.profile.selection, request: { audio_chunk_overlap_sec: overlaps[key] ?? 2 },
  } } } : option;
  useEffect(() => {
    if (region) return;
    let live = true;
    const release = requestSetupDetails();
    function changed() {
      live = false;
      setOptions([]);
      setRefresh(value => value + 1);
    }
    window.addEventListener(SELECTION_CHANGED, changed);
    void api.setupStatus().then(status => {
      if (!live) return;
      const routes = modelRoutes(status);
      if (!routes) throw new Error("invalid_preview");
      setProbeFailed(false);
      setMissingRelease(routes.some(route => route.family === "deformer" && route.selection_reason === "missing_release"));
      setOptions(routes.flatMap<OperationSlot & { binding?: ProfileBinding; name: string }>(route => {
        if ("family" in route && route.family === "dialogue_sidon2") {
          if (route.engine !== "audio.cpp" || route.task !== "ops" || route.running !== true || route.usable !== true
            || route.selectable !== true || route.selection_reason
            || (route.runningReleaseId != null && route.runningReleaseId !== route.release_id)
            || !route.backend || route.backend !== route.planned_backend || route.reason || route.identity_reason
            || route.packageReason || route.restartRequired || targetProblem(route)
            || !route.packages.some(pkg => pkg.installed === true && !pkg.busy && pkg.release_id === route.release_id
              && pkg.generation && pkg.generation === route.generation)) return [];
          return [{ operation: "separate_dialogue", model: route.route_id, name: route.model }];
        }
        const operation = operationSlots.find(slug => slug === route.profile_slug);
        if (!operation) return [];
        return route.packages.flatMap<OperationSlot & { binding: ProfileBinding; name: string }>(pkg => {
          const binding = resolveProfile(routes, route, pkg, "ops");
          if (operation === "deformer") {
            if (!binding) return [];
            return [{ operation: "separate_instruments" as const, model: route.route_id, binding, name: route.model,
              profile: { release_id: pkg.release_id, generation: pkg.generation,
                plannedTargetId: route.plannedTargetId ?? undefined, revision: route.revision ?? undefined,
                selection: { route_id: route.route_id, session: {}, request: {}, targetId: route.requestedTargetId ?? undefined } } }];
          }
          return binding ? [{ operation, model: route.route_id, binding, name: route.model }] : [];
        });
      }));
    }).catch(() => { if (live) setProbeFailed(true); });
    return () => { live = false; window.removeEventListener(SELECTION_CHANGED, changed); release(); };
  }, [region, refresh]);
  useEscapeLayer(onClose);
  useLayoutEffect(() => {
    const previous = document.activeElement;
    const element = dialog.current!;
    element.showModal();
    return () => {
      element.close();
      if (previous instanceof HTMLElement) previous.focus();
    };
  }, []);

  const number = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 6 });
  const range = useMemo(() => ({ start: Number(start), end: Number(end) }), [start, end]);
  const valid = start !== "" && end !== "" && range.start >= 0 && range.end > range.start && range.end <= limit;
  const stale = pid !== base.pid || project !== base.project || rev !== base.rev || rev === undefined || !currentBase(project, rev);
  const field = (label: string, value: string, change: (value: string) => void) => (
    <div className="flex flex-wrap items-center gap-2">
      <label className="flex flex-1 flex-wrap items-center justify-between gap-1">{label}
        <input type="number" min={0} max={limit} step="any" className="rounded border border-border bg-surface-2 p-1 w-28 max-w-full"
          value={value} onChange={e => change(e.target.value)} />
      </label>
      <button className={button} aria-label={t("listenProcess.mark", { label })} onClick={() => change(String(cursor))}>
        {t("listenProcess.here")}
      </button>
    </div>
  );
  const bounds = <>
    {field(t("listenProcess.start"), start, setStart)}
    {field(t("listenProcess.end"), end, setEnd)}
    <div className="flex flex-wrap items-center justify-between gap-2">
      <span role="status">{valid ? t("listenProcess.range", { start: number.format(range.start), end: number.format(range.end) }) : t("listenProcess.invalid")}</span>
      <button className={button} onClick={() => { setStart(""); setEnd(""); }}>{t("listenProcess.reset")}</button>
    </div>
  </>;
  return <dialog ref={dialog} aria-labelledby="process-title" onCancel={e => { e.preventDefault(); onClose(); }} className="m-auto w-[min(94vw,520px)] max-h-[90vh] overflow-auto rounded-xl glass-panel backdrop:bg-[var(--scrim)] text-text text-[13px] p-4 space-y-3">
    <header className="flex items-center gap-2">
      <h2 id="process-title" className="font-semibold">{region ? t("idea10.title") : t("listenProcess.title")}</h2>
      {!region && <Hint text={t("listenProcess.hint")} />}
      <button className="ml-auto p-1" aria-label={t("a11y.close")} onClick={onClose}><X size={16} /></button>
    </header>
    {stale ? <p role="alert">{t("speech.changedElsewhere")}</p> : <>
      {!region && !copy && published && <PublishedExport key={pid + published} pid={pid} file={published} />}
      {copy && <section className="space-y-2 break-words">
        <p role="status" tabIndex={-1} ref={saved} className="focus-visible:outline-accent">{t("listenCopy.created")}</p>
        <FileActions pid={copy.project_id} file={copy.export_file} label={t("listenCopy.save")} />
        {onCopy && <button className={button} onClick={() => {
          if (currentBase(project, rev)) onCopy(copy.project_id);
        }}>{t("listenCopy.open")}</button>}
      </section>}
      {region ? <RegionEffect pid={pid} project={project} bounds={bounds} limit={limit}
        range={valid ? range : null} setCursor={setCursor} cursor={cursor}>
        {({ context, regions }) => <Comparison key={JSON.stringify([range, context, regions])} pid={pid} project={project}
          rev={rev} range={context} regions={regions} onCopy={onCopy} />}
      </RegionEffect> : <>
      <label className="block">{t("listen.position")} {number.format(cursor)} / {number.format(limit)}
        <input type="range" min={0} max={limit} step="any" value={cursor} onChange={e => setCursor(e.target.valueAsNumber)}
          className="block w-full accent-accent" />
      </label>
      {bounds}
      {probeFailed && <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>}
      {!options.some(option => option.operation === "separate_dialogue") && <p className="text-muted">{t("idea11.missing")}</p>}
      {missingRelease && <p className="text-muted">{t("deformer.missing")}</p>}
      {(options.length > 0 || model) && <label className="flex flex-wrap items-center gap-2">{t("modelSettings.title")}
        <select className="max-w-full bg-surface-2 p-1" value={model} onChange={e => {
          const next = e.target.value;
          setDraft({ model: next, overlaps });
          drafts.set(project, { model: options.some(item => item.model === next && item.profile) ? next : "", overlaps });
        }}>
          <option value="">{t("listenProcess.run")}</option>
          {model && !slot && <option disabled value={model}>{t("speech.engineUnavailable")}</option>}
          {options.map(option => <option key={option.model} value={option.model}>{option.operation === "separate_dialogue"
            ? t("idea11.title") : option.profile ? t("deformer.title", { model: option.name }) : option.name}</option>)}
        </select>
      </label>}
      {slot?.binding && <ProfileSlot binding={slot.binding}
        values={slot.profile?.selection ?? { route_id: slot.model, session: {}, request: {} }}
        allowed={!!slot.profile} onChange={values => {
          const value = values.request.audio_chunk_overlap_sec;
          if (typeof value === "number") update({ model, overlaps: { ...overlaps, [key]: value } });
        }} />}
      {valid && (!model || slot) && <Comparison key={JSON.stringify([range, model, slot?.profile])} pid={pid} project={project} rev={rev} range={range}
        slot={slot} onCopy={slot?.operation === "separate_dialogue" ? onCopy : undefined}
        pending={pending} copiedId={copy?.previewId} copyTrack={async preview => {
          if (copying.current) return;
          if (!currentBase(project, rev)) throw new Error("project_changed");
          if (Date.now() >= preview.expires_at_ms) throw new Error("expired");
          const controller = new AbortController();
          copying.current = controller;
          setPending(true);
          try {
            const result = await copyProcess(pid, preview.preview_id, rev, controller.signal);
            if (!controller.signal.aborted) setCopy({ ...result, previewId: preview.preview_id });
          } finally {
            copying.current = null;
            setPending(false);
          }
        }} />}
      </>}
    </>}
  </dialog>;
}

function PublishedExport({ pid, file }: { pid: string; file: string }) {
  const { t } = useTranslation();
  const [available, setAvailable] = useState(false);
  const [failure, setFailure] = useState<string>();
  useEffect(() => {
    let active = true;
    void speechApi.exports(pid).then(({ files }) => {
      if (active) setAvailable(files.some(item => item.file === file && item.bytes > 0));
    }).catch(error => { if (active) setFailure(errorText(error)); });
    return () => { active = false; };
  }, [pid, file]);
  if (failure) return <p role="alert" className="text-warn break-words">{failure}</p>;
  return available && <FileActions pid={pid} file={file} label={t("listenCopy.save")} />;
}

function Comparison({ pid, project, rev, range, regions, onCopy, slot, copyTrack, copiedId, pending }: {
  copiedId?: string;
  copyTrack?: (preview: Preview) => Promise<void>;
  pending?: boolean;
  slot?: OperationSlot;
  pid: string; project: ListenProject; rev: number; range: Interval; regions?: Region[]; onCopy?: (pid: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const [preview, setPreview] = useState<Preview | null>(null);
  const [failure, setFailure] = useState<string>();
  const [working, setWorking] = useState(false);
  const [heard, setHeard] = useState(false);
  const dialogue = slot?.operation === "separate_dialogue";
  const [order, setOrder] = useState<DialogueOrder>([0, 1]);
  const [speakers, setSpeakers] = useState<DialogueSpeakers>([null, null]);
  const neighbours = useMemo(() => {
    if (!dialogue) return [];
    const lines = project.lines.filter(line => !line.hidden && !line.flag && line.start >= 0 && line.end > line.start
      && line.end <= project.duration && !line.words.some(word => word.cut)
      && (line.end <= range.start || line.start >= range.end));
    const before = lines.findLast(line => line.end <= range.start);
    const after = lines.find(line => line.start >= range.end);
    return [before, after].filter(line => line !== undefined).filter(line => !project.lines.some(other =>
      other !== line && other.end > line.start && other.start < line.end));
  }, [dialogue, project, range]);
  const [active, setActive] = useState<number | null>(null);
  const [levels, setLevels] = useState<Record<number, number>>({});
  const [unavailable, setUnavailable] = useState<number[]>([]);
  const [position, setPosition] = useState(0);
  const job = useRef<AbortController | null>(null);
  // A finished retry clears job.current, but still owns its displayed result.
  const generation = useRef(0);
  const playback = useRef<AbortController | null>(null);
  const player = useRef<HTMLAudioElement | null>(null);
  const offset = useRef(0);
  const windowRange = preview ?? range;
  const length = windowRange.end - windowRange.start;

  useLayoutEffect(() => () => {
    generation.current++;
    job.current?.abort();
    playback.current?.abort();
  }, []);

  useEffect(() => {
    if (!preview) return;
    const timer = window.setTimeout(() => {
      playback.current?.abort();
      setActive(null);
      setPreview(null);
      setFailure(t("listenProcess.expired"));
    }, Math.max(0, preview.expires_at_ms - Date.now()));
    return () => window.clearTimeout(timer);
  }, [preview, t]);

  function stop() {
    playback.current?.abort();
    setActive(null);
  }

  function fail(error: unknown) {
    const code = error instanceof ApiError ? error.code : error instanceof Error ? error.message : "";
    if (code === "expired" || code === "project_changed" || code === "http_410" || code === "http_409") {
      stop();
      setPreview(null);
      setFailure(code === "expired" || code === "http_410" ? t("listenProcess.expired") : t("speech.changedElsewhere"));
    } else if (code === "separator unavailable") setFailure(t("listenProcess.missing"));
    else if (code === "operation unavailable") setFailure(t("speech.engineUnavailable"));
    else if (code === "missing_release") setFailure(t("deformer.missing"));
    else if (code === "invalid_preview") setFailure(t("listenProcess.invalidResult"));
    else if (error instanceof JobCancelledError) setFailure(t("listenProcess.cancelled"));
    else setFailure(errorText(error));
  }

  async function run() {
    if (job.current) return;
    stop();
    setHeard(false);
    setOrder([0, 1]);
    setSpeakers([null, null]);
    setPreview(null);
    setUnavailable([]);
    setFailure(undefined);
    setWorking(true);
    const controller = new AbortController();
    job.current = controller;
    const attempt = ++generation.current;
    try {
      const result = await processSelection(pid, project, rev, range, controller.signal, error => {
        if (attempt === generation.current) fail(error);
      }, regions, slot);
      if (controller.signal.aborted) return;
      setPreview(result);
    } catch (error) {
      if (!controller.signal.aborted) fail(error);
    } finally {
      if (job.current === controller) {
        job.current = null;
        if (!controller.signal.aborted) setWorking(false);
      }
    }
  }

  async function save() {
    if (!preview || (!dialogue && !heard) || !onCopy || job.current) return;
    stop();
    const controller = new AbortController();
    job.current = controller;
    const attempt = ++generation.current;
    setWorking(true);
    setPreview(null);
    setFailure(undefined);
    try {
      const cancelError = (error: unknown) => {
        if (attempt === generation.current) fail(error);
      };
      const copy = dialogue
        ? await keepDialogue(project, preview, order, speakers, controller.signal, cancelError)
        : await keepRegion(project, preview, controller.signal, cancelError);
      if (!controller.signal.aborted) onCopy(copy);
    } catch (error) {
      if (!controller.signal.aborted) fail(error);
    } finally {
      if (job.current === controller) {
        job.current = null;
        if (!controller.signal.aborted) setWorking(false);
      }
    }
  }

  async function play(index: number) {
    stop();
    if (active === index) return;
    const controller = new AbortController();
    playback.current = controller;
    const { signal } = controller;
    setActive(index);
    setFailure(undefined);
    const audio = new Audio();
    player.current = audio;
    audio.volume = levels[index] ?? 1;
    const neighbour = neighbours[-index - 2];
    const origin = neighbour ? neighbour.start : index < 0 ? windowRange.start : 0;
    const until = neighbour ? neighbour.end : origin + length;
    let url: string | undefined;
    let frame = 0;
    let started = false;
    function sync() {
      if (neighbour) return;
      offset.current = Math.max(0, Math.min(length, audio.currentTime - origin));
      setPosition(offset.current);
    }
    signal.addEventListener("abort", () => {
      if (started) sync();
      cancelAnimationFrame(frame);
      audio.pause();
      audio.removeAttribute("src");
      if (player.current === audio) player.current = null;
      if (url) URL.revokeObjectURL(url);
    }, { once: true });
    function finish() {
      stop();
      if (neighbour) return;
      offset.current = 0;
      setPosition(0);
    }
    function tick() {
      if (signal.aborted) return;
      sync();
      if (audio.currentTime >= until) finish();
      else frame = requestAnimationFrame(tick);
    }
    function failed(error: unknown) {
      if (signal.aborted) return;
      stop();
      if (index >= 0) setUnavailable(previous => [...previous, index]);
      if (regions) setHeard(false);
      fail(error);
    }
    try {
      if (!currentBase(project, rev)) throw new Error("project_changed");
      if (index >= 0) {
        if (!preview) throw new Error("invalid_preview");
        const blob = await previewAudio(preview, index, signal);
        if (signal.aborted) return;
        if (!currentBase(project, rev)) throw new Error("project_changed");
        url = URL.createObjectURL(blob);
        audio.src = url;
      } else {
        audio.src = listenApi.audioUrl(pid);
      }
      audio.onended = () => { if (!signal.aborted) finish(); };
      audio.onerror = () => failed(new Error(t("listenProcess.audioError")));
      if (offset.current >= length) offset.current = 0;
      audio.currentTime = neighbour ? origin : origin + offset.current;
      audio.addEventListener("timeupdate", () => {
        if (!signal.aborted && audio.currentTime >= until) finish();
      });
      await audio.play();
      if (signal.aborted) return;
      started = true;
      if (index >= 0) setHeard(true);
      tick();
    } catch (error) { failed(error); }
  }

  const row = (index: number, label: string) => (
    <div key={index} className="flex flex-wrap items-center gap-2">
      <button className={button} disabled={working || unavailable.includes(index)} aria-pressed={active === index} onClick={() => void play(index)}>
        {active === index ? t("listen.pause") : t("listen.play")} {label}
      </button>
      {unavailable.includes(index) ? <span className="text-warn">{t("listenProcess.unavailable")}</span> :
        <input type="range" aria-label={t("listenProcess.volume", { label })} min={0} max={1} step={0.01}
          className="min-w-0 flex-1 accent-accent" value={levels[index] ?? 1}
          onChange={e => {
            const volume = e.target.valueAsNumber;
            if (active === index && player.current) player.current.volume = volume;
            setLevels({ ...levels, [index]: volume });
          }} />}
    </div>
  );
  return <section className="space-y-2 border-t border-border pt-3">
    {working ? <button className={button} onClick={() => {
      job.current?.abort();
      job.current = null;
      stop();
      setWorking(false);
      setFailure(t("listenProcess.cancelled"));
    }}>{t("listenProcess.cancel")}</button> :
      <button disabled={pending || regions?.length === 0} className="rounded-lg px-3 py-2 bg-accent text-on-accent font-semibold disabled:opacity-40" onClick={() => void run()}>{regions || slot ? t("idea10.preview") : t("listenProcess.run")}</button>}
    <input className="block w-full accent-accent" aria-label={t("listenProcess.position")} type="range" min={0} max={length}
      step="any" value={position} onChange={e => { stop(); offset.current = e.target.valueAsNumber; setPosition(offset.current); }} />
    {row(-1, dialogue ? t("idea11.mix") : t("listenProcess.original"))}
    {preview && <>
      <p className="text-muted">{t("listenProcess.until", { date: new Date(preview.expires_at_ms).toLocaleString(i18n.language) })}</p>
      {preview.markers && <ol className="flex flex-wrap gap-2 tabnum">
        {preview.markers.map(frame => <li key={frame}>
          <button className={button} onClick={() => {
            stop();
            offset.current = frame / preview.rate;
            setPosition(offset.current);
          }}>{(preview.start + frame / preview.rate).toLocaleString(i18n.language, { maximumFractionDigits: 6 })}</button>
        </li>)}
      </ol>}
      {dialogue ? <>
        <p className="text-warn">{t("idea11.risk")}</p>
        {order.map((index, lane) => {
          const label = t("idea11.track", { n: (lane + 1).toLocaleString(i18n.language) });
          return <div key={index} className="space-y-1">
            <progress className="block w-full accent-accent" aria-label={label} value={position} max={length} />
            {row(index, label)}
            <select className="max-w-full bg-surface-2 p-1" aria-label={label} value={speakers[lane] ?? ""}
              onChange={e => {
                const next: DialogueSpeakers = [...speakers];
                next[lane] = e.target.value || null;
                setSpeakers(next);
              }}>
              <option value="">{t("idea11.unknown")}</option>
              {Object.entries(project.speakers).map(([key, name]) =>
                <option key={key} value={key} disabled={speakers[1 - lane] === key}>{name}</option>)}
            </select>
          </div>;
        })}
        <button className={button} aria-pressed={order[0] === 1} onClick={() => {
          setOrder(order[0] === 0 ? [1, 0] : [0, 1]);
          setSpeakers([speakers[1], speakers[0]]);
        }}>{t("idea11.swap")}</button>
        {neighbours.map((line, i) => row(-2 - i, t(line.end <= range.start ? "idea11.before" : "idea11.after",
          { name: project.speakers[line.speaker] ?? line.speaker })))}
      </> : preview.tracks.map(({ index }) => row(index, slot?.profile ? t(`deformer.${instrumentIds[index]}`)
        : regions ? t("idea10.result") : t("listenProcess.track", { n: (index + 1).toLocaleString(i18n.language) })))}
      {preview.details?.regions.map(({ start, end }, index) => {
        const frames = Math.round(end * preview.rate) - Math.round(start * preview.rate);
        const fade = Math.min(Math.floor(preview.rate / 200), Math.floor(frames / 2));
        const format = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 6 });
        return <p key={index}>{t("idea10.fade", { start: format.format(start), end: format.format(end), ms: format.format(fade * 1000 / preview.rate) })}
          {preview.details?.warnings.filter(w => w.index === index).map(w =>
            <strong className="block text-warn" key={w.code}>{t(`idea10.${w.code}`)}</strong>)}</p>;
      })}
    </>}
    {copyTrack && preview && preview.preview_id !== copiedId && !regions && !dialogue && preview.tracks.length === 1 &&
      <div className="space-y-1">
        <p className="text-muted break-words">{t("listenCopy.hint")}</p>
        <button className={button} disabled={pending || working || unavailable.includes(0)}
          onClick={() => {
            setFailure(undefined);
            void copyTrack(preview).catch(fail);
          }}>{pending ? t("speech.saving") : t("listenCopy.create")}</button>
      </div>}
    {onCopy && <button className={button} disabled={!preview || (!dialogue && !heard) || working || unavailable.length > 0}
      onClick={() => void save()}>{dialogue ? t("idea11.keep") : t("idea10.keep")}</button>}
    {failure && <p role="alert" className="text-warn break-words">{failure}</p>}
  </section>;
}
