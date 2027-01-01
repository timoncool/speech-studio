import { useEffectEvent, useLayoutEffect, useMemo, useRef, useState, type ChangeEvent, type MouseEvent } from "react";
import { useTranslation } from "react-i18next";
import { Download, FolderInput, Loader2, Package, Sparkles, X } from "lucide-react";
import { EXPORT_FORMATS, speechApi, type AcxReport, type ExportAudioResult, type ExportBookResult, type ExportFormat, type ExportPart, type ExportProblem, type ExportResult, type SpeechProject } from "../../lib/speech";
import { followJob } from "../../lib/followJob";
import { api, isObsoleteSnapshot, JobCancelledError, projectRev, snapshotRev } from "../../lib/api";
import type { ExportCheck, ExportProgress, ExportScope } from "../../lib/speech";
import ExportSources from "./ExportSources";
import PersonalArchive from "./PersonalArchive";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import FileActions from "./FileActions";
import { useEscapeLayer } from "../../lib/escape";
import Hint from "../Hint";
import { clock } from "../../lib/listen";

function AcxChecks({ report }: { report: AcxReport }) {
  const { t, i18n } = useTranslation();
  return (
    <div role="status" className={`rounded-lg border p-3 space-y-1 ${report.passed ? "border-[var(--color-accent)]/40" : "border-[var(--color-warn)]/40"}`}>
      <p className="text-[12px] font-semibold">{report.passed ? t("speech.acxPassed") : t("speech.acxFailed")}</p>
      <ul className="text-[11px] space-y-0.5">
        {report.checks.map((c) => {
          const digits = ["rms", "peak", "noise_floor", "length"].includes(c.name) ? 1 : 2;
          const value = c.name === "length" ? c.value / 60 : c.value;
          const v = value.toLocaleString(i18n.language, { minimumFractionDigits: digits, maximumFractionDigits: digits });
          return (
            <li key={c.name} className={c.passed ? "text-[var(--color-muted)]" : "text-[var(--color-warn)]"}>
              {c.passed ? "✓" : "✗"} {t(`speech.acx_${c.name}`, { v })}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

function subtitles(part: Pick<ExportPart, "subtitle_files" | "subtitles">) {
  const files = new Set(part.subtitle_files);
  if (part.subtitles) files.add(part.subtitles);
  return [...files];
}

function isEpubResult(result: ExportResult | null): result is ExportBookResult {
  if (!result) return false;
  const value = result as Partial<ExportBookResult>;
  return typeof value.file === "string" && value.file.endsWith(".epub")
    && typeof value.manifest === "string" && value.manifest.endsWith(".sha256")
    && typeof value.duration === "number" && Number.isFinite(value.duration) && value.duration >= 0
    && (value.sync === "word" || value.sync === "phrase" || value.sync === "mixed");
}

type DisplayPart = Partial<ExportPart> & { file: string };
type Plan = { id: string; total: number; ready: Map<number, DisplayPart>; retried?: number };

function validFolder(path: string, report = false) {
  const bytes = new TextEncoder();
  const segments = path.split(/[/\\]/);
  return (report ? segments.length <= 64 : bytes.encode(path).length <= 1024 && segments.length <= 32) && segments.every(name =>
    name && name.trim() === name && bytes.encode(name).length <= 255 && !name.includes("..") && !name.endsWith(".")
    && !/[<>:"|?*\p{Cc}]/u.test(name)
    && !/^(con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[1-9¹²³]) *(?:\.|$)/i.test(name));
}

function reportId(file: unknown, clips: boolean): string | null {
  if (typeof file !== "string") return null;
  let name = file;
  if (file.startsWith("@export-")) {
    const hex = file.slice(8);
    if (!/^(?:[0-9a-f]{2})+$/i.test(hex)) return null;
    const bytes = Uint8Array.from(hex.match(/../g)!, pair => parseInt(pair, 16));
    try {
      name = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
    } catch (error) {
      if (error instanceof TypeError) return null;
      throw error;
    }
    if (!name.includes("/")) return null;
  }
  if (!/(?:^|\/)[^/]+\.sources\.json$/.test(name) || name.includes("\\") || !validFolder(name, true)) return null;
  if (!file.includes("/")) return file;
  // Unscoped clips return a relative name, but single-file routes require one export ID.
  if (!clips || !/^[^/]+\/clips\.sources\.json$/.test(file)) return null;
  return "@export-" + Array.from(new TextEncoder().encode(file), byte => byte.toString(16).padStart(2, "0")).join("");
}

async function checkSavedExport(pid: string, target: string | ExportScope | undefined, flush: () => Promise<unknown>, current: () => boolean) {
  await flush();
  if (!current()) return null;
  const check = await speechApi.exportCheck(pid, target);
  if (!current()) return null;
  const failure = check.problems.find((p) => "detail" in p);
  if (failure && "detail" in failure) throw new Error(String(failure.detail));
  return check;
}

// -1: a file per chapter
const PART_MINUTES = [0, -1, 60, 120, 300, 600] as const;

// In the scrollable dialog the ShareMenu needs its own row, not an absolute
// box extending past the final file or to the right of a long filename.
const shareLayout = [
  "[&_div:has(>div>[role=menu])]:grid [&_div:has(>div>[role=menu])]:grid-cols-[minmax(0,1fr)_auto_auto]",
  "[&_div:has(>[role=menu])]:contents",
  "[&_[role=menu]]:relative [&_[role=menu]]:inset-auto [&_[role=menu]]:col-span-full [&_[role=menu]]:justify-self-end",
  "[&_[role=menu]]:max-w-full [&_[role=menu]]:max-h-[45vh] [&_[role=menu]]:overflow-y-auto",
].join(" ");

export default function ExportDialog({ pid, project, onChange, flush, onClose, onVoiceMissing, onDone }: {
  pid: string;
  project: SpeechProject;
  onChange: (f: (p: SpeechProject) => SpeechProject) => void;
  flush: () => Promise<unknown>;
  onClose: () => void;
  onVoiceMissing: (ids: string[]) => void;
  onDone: (file: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const [outputKind, setOutputKind] = useState<"audio" | "epub" | "pack">(
    project.chapters.length ? "audio" : "pack");
  const transfer = outputKind === "pack";
  const isBook = !!project.book || project.chapters.length > 1;
  const epub = outputKind === "epub" && isBook;
  const [chapter, setChapter] = useState<string>();
  const chapterIndex = project.chapters.findIndex((c) => c.id === chapter);
  const missingChapter = chapter !== undefined && chapterIndex < 0;
  const [mode, setMode] = useState<"book" | ExportScope["kind"]>("book");
  const [ids, setIds] = useState<string[]>([]);
  const [first, setFirst] = useState("");
  const [last, setLast] = useState("");
  const [filter, setFilter] = useState("");
  const [template, setTemplate] = useState("");
  const [subfolder, setSubfolder] = useState("");
  const addressed = mode !== "book";
  const invalidFolder = addressed && !!subfolder && !validFolder(subfolder);
  const blocks = useMemo(() => project.chapters.flatMap((c, ci) => c.blocks.flatMap((b, bi) => b.hidden ? [] : [{
    id: b.id, chapter: c.id, label: [ (ci + 1).toLocaleString(i18n.language), c.title, (bi + 1).toLocaleString(i18n.language), b.speaker, b.text?.slice(0, 90) ].join(" · "),
  }])), [project.chapters, i18n.language]);
  const selected = new Set(ids);
  const orderedIds = blocks.filter(b => selected.has(b.id)).map(b => b.id);
  const start = blocks.findIndex(b => b.id === first);
  const end = blocks.findIndex(b => b.id === last);
  const target: string | ExportScope | undefined = mode === "book" ? chapter : mode === "blocks" ? { kind: mode, ids: orderedIds }
    : mode === "range" ? { kind: mode, first, last } : { kind: mode };
  const targetKey = JSON.stringify([outputKind, target]);
  const scoped = mode === "blocks" ? orderedIds
    : mode === "range" ? blocks.slice(start, end + 1).map(b => b.id)
    : blocks.filter(b => chapter === undefined || chapter === b.chapter).map(b => b.id);
  const empty = transfer || !scoped.length || (mode === "blocks" && ids.length !== orderedIds.length)
    || (mode === "range" && (start < 0 || end < start));
  function voicedCount(issues: ExportProblem[]) {
    const unavailable = new Set(issues.filter(p => p.state !== "duration").map(p => p.block));
    return scoped.filter(id => !unavailable.has(id)).length;
  }
  const generation = useRef(0);
  const launching = useRef<number | null>(null);
  const exportName = project.settings.export_name ?? "";
  const clipName = project.settings.clip_name ?? "";
  // Editing the naming template must not unmount the focused input or revoke an exception for the same takes.
  const scope = useMemo(() => JSON.stringify({
    ...project, settings: { ...project.settings, clip_name: undefined, export_name: undefined },
  }), [project]);
  const [preflightResult, setPreflightResult] = useState<{
    id: number; check: ExportCheck | null; sourcesChanged: boolean; error: string | null;
  } | null>(null);
  const [retry, setRetry] = useState(0);
  const [format, setFormat] = useState<ExportFormat>(project.settings.loudness === "acx" ? "mp3" : "wav");
  const [operation, setOperation] = useState<{ kind: "check" | "job" | "save"; owner: number } | null>(null);
  const busy = operation !== null;
  const [previous, setPrevious] = useState({ pid, targetKey, scope, empty, retry, exportName, clipName, template, subfolder, checkId: 0 });
  const [delivery, setDelivery] = useState<{
    source: typeof previous; plan: Plan | null; result: ExportResult | null;
  } | null>(null);
  // Template edits invalidate files and retries even when the preflight remains valid.
  const plan = delivery?.source === previous ? delivery.plan : null;
  const result = delivery?.source === previous ? delivery.result : null;
  const [progress, setProgress] = useState<{
    source: typeof previous; job: string; stopping: boolean; percent?: number;
  } | null>(null);
  const activeJob = progress?.source === previous ? progress : null;
  const book = isEpubResult(result) ? result : null;
  const ready = plan && [...plan.ready].sort(([a], [b]) => a - b).map(([, part]) => part);
  const audioResult: ExportAudioResult | null = result && !book ? result as ExportAudioResult : null;
  const joined = audioResult && "file" in audioResult ? audioResult : null;
  const clips = audioResult && "files" in audioResult ? audioResult.files : null;
  const [files, setFiles] = useState<{ file: string; bytes: number; mtime: number }[] | null>(null);
  const fileListGeneration = useRef(0);
  const [perBlock, setPerBlock] = useState(false);
  const [partMinutes, setPartMinutes] = useState(0);
  const [chapterMinutes, setChapterMinutes] = useState(0);
  const split = chapter === undefined ? partMinutes : chapterMinutes;
  const [allowDuration, setAllowDuration] = useState(false);
  const [allowUnvoiced, setAllowUnvoiced] = useState(false);
  const [withStems, setWithStems] = useState(false);
  const [saved, setSaved] = useState<{ source: typeof previous; folder: string } | null>(null);
  const savedFolder = saved?.source === previous ? saved.folder : null;
  /** An error shows beside what failed: the export (and the check before it), the package or the list of files. */
  const [failure, setFailure] = useState<{ source: typeof previous; at: "export" | "pack" | "files"; text: string } | null>(null);
  const error = failure && (failure.at === "export" ? failure.source === previous : failure.source.pid === pid)
    ? failure : null;
  const setError = (text: string | null, at: "export" | "pack" | "files" = "export") =>
    setFailure(text ? { source: previous, at, text } : null);
  const shown = (at: "export" | "pack" | "files") => error?.at === at && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error.text}</p>;
  const [audioChoice, setAudioChoice] = useState<{ project: SpeechProject; enabled: boolean } | null>(null);
  const withAudio = audioChoice?.project === project && audioChoice.enabled;
  const [personal, setPersonal] = useState(false);
  const [rate, setRate] = useState(0);
  const [bits, setBits] = useState(0);
  const [kbps, setKbps] = useState(0);
  const pickClass = "bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-1.5 py-1 text-[12px]";
  const [pack, setPack] = useState<{ project: SpeechProject; file: string } | null>(null);
  const [packing, setPacking] = useState(false);
  const packRequest = useRef<symbol | null>(null);
  const packProject = useRef(project);
  useLayoutEffect(() => { packProject.current = project; }, [project]);
  useLayoutEffect(() => () => { packRequest.current = null; }, [pid]);
  const runPack = async () => {
    if (packRequest.current) return;
    const request = Symbol();
    packRequest.current = request;
    setPacking(true);
    setError(null);
    try {
      await flush();
      if (packRequest.current !== request) return;
      const revision = projectRev(pid);
      // Saving can install a new object. Never transfer consent to an unrelated edit.
      const saved = packProject.current;
      if (saved !== project && JSON.stringify(saved) !== JSON.stringify(project)) {
        throw new Error(t("speech.changedElsewhere"));
      }
      const current = () => packProject.current === saved && !isObsoleteSnapshot(saved)
        && projectRev(pid) === revision && (snapshotRev(saved) === undefined || snapshotRev(saved) === revision)
        && (snapshotRev(saved) !== undefined || !isObsoleteSnapshot(project));
      if (!current() || revision === undefined) throw new Error(t("speech.changedElsewhere"));
      const result = await speechApi.pack(pid, withAudio, revision);
      if (packRequest.current !== request) return;
      if (!current()) throw new Error(t("speech.changedElsewhere"));
      setPack({ project: saved, file: result.file });
    } catch (e) {
      if (packRequest.current === request) setError(errorText(e), "pack");
    } finally {
      if (packRequest.current === request) {
        packRequest.current = null;
        setPacking(false);
      }
    }
  };
  useEscapeLayer(() => { if (!busy) onClose(); });
  const closeButton = useRef<HTMLButtonElement>(null);
  const projectButton = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    const close = closeButton.current!;
    const dialog = close.closest<HTMLElement>('[role="dialog"]')!;
    // EditorMore removes its focused menu item in the same commit that mounts this dialog.
    const activeElement = document.activeElement;
    const editor = dialog.closest("main");
    const opener = editor && (activeElement === document.body || !activeElement?.isConnected)
      ? Array.from(editor.querySelectorAll<HTMLButtonElement>('button[aria-haspopup="menu"]'))
        .find(button => button.getAttribute("aria-label") === i18n.t("nav.editorMore"))
      : activeElement;
    const containTab = (event: KeyboardEvent) => {
      if (event.key !== "Tab" || event.defaultPrevented) return;
      const active = document.activeElement;
      // Starting a job can disable or remove the focused action, leaving focus on body.
      if (active !== document.body && !dialog.contains(active)) return;
      const controls = [...dialog.querySelectorAll<HTMLElement>("button, input, select, textarea, a[href], summary, [tabindex]")]
        .filter(node => node.tabIndex >= 0 && !node.matches(":disabled") && !node.closest("[hidden], [inert]")
          && (!node.closest("details:not([open])") || node.matches("details > summary")));
      const first = controls[0];
      const last = controls.at(-1);
      if (active !== document.body && active !== (event.shiftKey ? first : last)) return;
      event.preventDefault();
      (event.shiftKey ? last : first)?.focus();
    };
    document.addEventListener("keydown", containTab);
    close.focus();
    return () => {
      document.removeEventListener("keydown", containTab);
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    };
  }, [i18n]);
  function clearOutput() {
    setOperation((active) => active?.kind === "check" ? null : active);
    setDelivery(null);
    setProgress(null);
    setSaved(null);
    setFailure((failure) => failure?.at === "export" ? null : failure);
  }
  function resetOutput() {
    generation.current++;
    launching.current = null;
    clearOutput();
  }
  const { checkId } = previous;
  // A queued response can be replayed after a higher-priority scope change.
  const currentCheck = preflightResult?.id === checkId ? preflightResult : null;
  const check = currentCheck?.check;
  const problems = check?.problems ?? null;
  const checkError = currentCheck?.error ?? null;
  const checkChanged = previous.pid !== pid || previous.targetKey !== targetKey || previous.scope !== scope
    || previous.empty !== empty || previous.retry !== retry;
  if (checkChanged || previous.exportName !== exportName || previous.clipName !== clipName
    || previous.template !== template || previous.subfolder !== subfolder) {
    setPrevious({ pid, targetKey, scope, empty, retry, exportName, clipName, template, subfolder,
      checkId: checkChanged ? checkId + 1 : checkId });
    clearOutput();
    if (checkChanged) {
      if (previous.pid !== pid) {
        setFailure(null);
        setPack(null);
        setPacking(false);
        setAudioChoice(null);
        setPersonal(false);
      }
      setPreflightResult(null);
      setAllowDuration(false);
      setAllowUnvoiced(false);
    }
  }
  useLayoutEffect(() => {
    generation.current++;
    launching.current = null;
    return () => { generation.current += 1; };
  }, [previous]);

  const preflight = useEffectEvent((current: () => boolean) => checkSavedExport(pid, target, flush, current));
  useLayoutEffect(() => {
    let active = true;
    if (!empty) {
      preflight(() => active).then((checked) => {
        if (checked && active) setPreflightResult({ id: checkId, check: checked, sourcesChanged: false, error: null });
      }, (e: unknown) => {
        if (active) setPreflightResult({ id: checkId, check: null, sourcesChanged: false, error: errorText(e) });
      });
    }
    return () => { active = false; };
  }, [checkId, empty]);

  const voiced = problems ? voicedCount(problems) : 0;
  const counts: Record<string, number> = {};
  const unvoiced = new Set<string>();
  const repair: string[] = [];
  let blocking = 0;
  if (problems) {
    for (const p of problems) {
      counts[p.state] = (counts[p.state] ?? 0) + 1;
      const canSkip = p.state === "pending" || p.state === "missing" || p.state === "failed" || p.state === "stale";
      if (canSkip) unvoiced.add(p.block);
      if (canSkip || p.state === "modified") repair.push(p.block);
      if (!(allowDuration && p.state === "duration") && !(!epub && voiced > 0 && allowUnvoiced && canSkip)) blocking++;
    }
  }
  const tooLong = counts.duration > 0;
  const outputFormat = epub ? "EPUB" : format.toUpperCase();
  const readiness = problems && <p role="status" className="text-[13px] font-semibold">{t("uxexport.ready", {
    n: voiced.toLocaleString(i18n.language), total: scoped.length.toLocaleString(i18n.language),
  })}</p>;
  const stop = async () => {
    if (!activeJob || activeJob.stopping) return;
    const owner = generation.current;
    setProgress(current => current && { ...current, stopping: true });
    try {
      await api.cancelJob(activeJob.job);
    } catch (e) {
      if (generation.current === owner) {
        setProgress(current => current && { ...current, stopping: false });
        setError(errorText(e));
      }
    }
  };
  const run = async (index?: number) => {
    if (launching.current !== null || busy || !problems || !voiced || blocking || empty || invalidFolder || (addressed && epub)) return;
    const partRetry = index && plan ? { export_id: plan.id, part_index: index } : undefined;
    if (index !== undefined && !partRetry) return;
    let live = partRetry ? plan : null;
    resetOutput();
    if (live) setDelivery({ source: previous, plan: live, result: null });
    const current = generation.current;
    launching.current = current;
    setOperation({ kind: "check", owner: current });
    let checked: ExportCheck | null = null;
    try {
      checked = await checkSavedExport(pid, target, flush, () => current === generation.current);
      if (!checked || current !== generation.current) return;
      const fields = ["engine", "model", "weights_version", "weights_digest", "app_version",
        "voice_kind", "reference_id", "restriction", "state", "kept", "count"];
      const changed = JSON.stringify(checked.sources, fields) !== JSON.stringify(check?.sources, fields);
      setPreflightResult({ id: checkId, check: checked, sourcesChanged: changed, error: null });
      if (!voicedCount(checked.problems) || changed || checked.problems.length !== problems.length || checked.problems.some((p, i) =>
        p.block !== problems[i].block || p.state !== problems[i].state)) {
        setAllowDuration(false);
        setAllowUnvoiced(false);
        return;
      }
      setOperation({ kind: "job", owner: current });
      const { job_id } = epub
        ? await speechApi.export(pid, "epub", chapter, false, 0, tooLong && allowDuration)
        : await speechApi.export(pid, format, target, perBlock, perBlock ? 0 : Math.max(split, 0),
          tooLong && allowDuration, { sample_rate: rate || undefined, bits: bits || undefined, kbps: kbps || undefined },
          !perBlock && chapter === undefined && split === -1, !perBlock && withStems, unvoiced.size > 0 && allowUnvoiced,
          { template: addressed && template || undefined, subfolder: addressed && subfolder || undefined, retry: partRetry });
      if (current === generation.current) setProgress({ source: previous, job: job_id, stopping: false });
      // The server owns the project slot until this job finishes, even if its output is no longer wanted.
      const output = await followJob(job_id, "export", {
        onProgress(event) {
          if (current !== generation.current) return;
          const percent = event.pct;
          if (percent != null) setProgress(state => state && { ...state, percent });
          if (epub || event.stage !== "speech_export_part") return;
          const { export_id, part_index, part_total, part } = event as typeof event & ExportProgress;
          if (!export_id || !Number.isSafeInteger(part_index) || !Number.isSafeInteger(part_total)
            || part_index < 1 || part_index > part_total || !part?.file || !Number.isFinite(part.duration)
            || (live && (live.id !== export_id || live.total !== part_total || live.ready.has(part_index)))
            || (partRetry && partRetry.part_index !== part_index)) return;
          const ready = new Map(live?.ready);
          ready.set(part_index, { ...part, part_number: part.part_number ?? part_index });
          live = { id: export_id, total: part_total, ready };
          setDelivery({ source: previous, plan: live, result: null });
        },
      }) as ExportResult;
      if (current !== generation.current) return;
      if (epub) {
        if (!isEpubResult(output)) throw new Error(t("speech.epubInvalidResult"));
      } else if (isEpubResult(output)) {
        throw new Error(t("speech.epubInvalidResult"));
      }
      if (partRetry && live && !isEpubResult(output)) {
        const clip = "files" in output && output.files.length === 1 ? output.files[0] : undefined;
        const progress = live.ready.get(partRetry.part_index);
        const part = output.parts?.[0] ?? ("file" in output ? output :
          clip ? (progress?.file === clip ? progress : { file: clip }) : undefined);
        if (!part?.file) throw new Error(t("fk070.invalidPart"));
        const ready = new Map(live.ready);
        ready.set(partRetry.part_index, { ...part, part_number: partRetry.part_index });
        setDelivery({ source: previous, plan: { ...live, ready, retried: partRetry.part_index }, result: output });
      } else {
        setDelivery({ source: previous, plan: null, result: output });
      }
      if ("file" in output) onDone(output.file);
    } catch (e) {
      if (current !== generation.current) return;
      if (checked) {
        setError(e instanceof JobCancelledError ? t("fk070.stopped") : errorText(e));
      } else {
        setAllowUnvoiced(false);
        setPreflightResult({ id: checkId, check: null, sourcesChanged: false, error: errorText(e) });
      }
    } finally {
      if (launching.current === current) launching.current = null;
      if (generation.current === current) {
        generation.current++;
        setProgress(null);
      }
      setOperation((active) => active?.owner === current ? null : active);
    }
  };
  const outputs = ready ?? audioResult?.parts;
  const parts: DisplayPart[] = outputs?.length ? outputs.map((part) => {
    if (!joined || part.file !== joined.file) return part;
    // Some multipart responses list sidecars only on the top-level file. Its report is never a part report.
    return {
      ...part, subtitle_files: [...subtitles(joined), ...subtitles(part)],
      chapters: part.chapters ?? joined.chapters, table: part.table ?? joined.table,
      player: part.player ?? joined.player, timings: part.timings ?? joined.timings, recipe: part.recipe ?? joined.recipe,
    };
  }) : joined ? [joined] : clips && project.settings.loudness === "acx" ? clips.map((file, index) => ({
    file, part_number: index + 1, duration: clips.length === 1 ? audioResult?.duration : undefined,
    acx: clips.length === 1 ? audioResult?.acx : null,
  })) : clips ? clips.map(file => ({ file })) : [];
  const showAcx = !book && (project.settings.loudness === "acx" || !!audioResult?.acx || parts.some((p) => !!p.acx));
  const allFiles = new Set<string>(clips || undefined);
  const report = result && reportId(result.sources_file, !!clips);
  if (report && !plan) allFiles.add(report);
  const reportActions = result && (
    <div className="space-y-1 text-[12px] break-words [&_[role=alert]]:basis-full [&>div]:flex-wrap">
      {plan?.retried && <p className="font-semibold">{t("idea06.retry", { n: plan.retried.toLocaleString(i18n.language) })}</p>}
      {report ? <FileActions pid={pid} file={report} label={t("idea06.save")} />
        : result.sources_file === undefined ? <p role="status">{t("idea06.absent")}</p>
        : <p role="alert" className="text-[var(--color-warn)]">{t("idea06.invalid")}</p>}
      <p className="text-[var(--color-muted)]">{t("idea06.notice")}</p>
    </div>
  );
  if (book) {
    allFiles.add(book.file);
    allFiles.add(book.manifest);
  }
  if (clips && audioResult?.recipe) allFiles.add(audioResult.recipe);
  for (const part of parts) {
    for (const file of [part.file, ...subtitles(part), part.chapters, part.table, part.player, part.timings, part.recipe]) {
      if (file) allFiles.add(file);
    }
  }
  if (joined?.stems) allFiles.add(joined.stems);
  if (joined?.stems_float) allFiles.add(joined.stems_float);
  if (joined?.manifest) allFiles.add(joined.manifest);
  function retryPart({ currentTarget }: MouseEvent<HTMLButtonElement>) {
    void run(Number(currentTarget.value));
  }
  function changeName({ currentTarget }: ChangeEvent<HTMLInputElement>) {
    const { name, value } = currentTarget;
    if (name !== "clip_name" && name !== "export_name") return;
    resetOutput();
    onChange((p) => ({ ...p, settings: { ...p.settings, [name]: value } }));
  }
  const nameEditor = (clips: boolean) => {
    const setting = clips ? "clip_name" : "export_name";
    return (
      <label className="block text-[12px] space-y-1">
        <span>{t(clips ? "speech.clipName" : "speech.exportName")} <Hint text={t(clips ? "speech.clipNameHint" : "speech.exportNameHint")} /></span>
        <input name={setting} value={clips ? clipName : exportName} spellCheck={false} disabled={epub}
          onChange={changeName}
          placeholder={t(clips ? "speech.clipNamePlaceholder" : "speech.exportNamePlaceholder")}
          className="w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] mono focus:border-[var(--color-accent)] outline-none disabled:opacity-50" />
      </label>
    );
  };
  const saveAll = async () => {
    const current = generation.current;
    setOperation({ kind: "save", owner: current });
    setError(null);
    try {
      const { folder } = await speechApi.exportsToFolder(pid, [...allFiles]);
      if (current === generation.current) setSaved(folder === null ? null : { source: previous, folder });
    } catch (e) {
      if (current === generation.current) setError(errorText(e));
    } finally {
      setOperation((active) => active?.owner === current ? null : active);
    }
  };
  return (
    <div className="fixed inset-0 z-[60] overflow-y-auto glass-scrim anim-fade" onClick={() => { if (!busy) onClose(); }}>
      <div className="min-h-full flex items-start justify-center p-4 sm:p-6">
      <div role="dialog" aria-modal="true" aria-labelledby="ex-title" className={`w-[min(94vw,460px)] min-w-0 rounded-xl glass-panel anim-pop p-5 space-y-4 ${shareLayout}`}
        onClick={(e) => {
          e.stopPropagation();
          const trigger = e.target instanceof Element && e.target.closest('button[aria-haspopup="menu"]');
          if (!trigger) return;
          requestAnimationFrame(() => {
            if (trigger.isConnected) trigger.parentElement?.querySelector('[role="menu"]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
          });
        }}>
        <div className="flex items-center justify-between">
          <h2 id="ex-title" className="font-semibold">{t("speech.exportTitle")}</h2>
          <button ref={closeButton} onClick={onClose} disabled={busy} {...named(t("a11y.close"))} className="text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30"><X size={16} /></button>
        </div>
        <div role="group" aria-label={t("speech.epubModeGroup")} className="flex flex-wrap gap-2">
          {(["audio", "epub", "pack"] as const).map(kind => kind === "epub" && !isBook ? null : (
            <button key={kind} ref={kind === "pack" ? projectButton : undefined} type="button" disabled={busy || packing}
              aria-pressed={kind === (transfer ? "pack" : epub ? "epub" : "audio")}
              className={`${pickClass} grow font-semibold aria-pressed:border-[var(--color-accent)] aria-pressed:text-[var(--color-accent)] disabled:opacity-50`}
              onClick={() => {
                if (kind === "epub") setMode("book");
                if (kind !== "pack") {
                  setPersonal(false);
                  setAudioChoice(null);
                  setPack(null);
                }
                setOutputKind(kind);
              }}>{t(`uxexport.${kind}`)}</button>
          ))}
        </div>
        {!transfer && <>
        {epub ? <p className="text-[12px] text-[var(--color-muted)]">{t("speech.epubModeHint")}</p> :
        <div role="group" aria-label={t("speech.exportScope")} className="flex flex-wrap gap-1">
          {(["book", "blocks", "range"] as const).map(kind => (
            <button key={kind} className={`${pickClass} aria-pressed:text-[var(--color-accent)]`}
              aria-pressed={mode === kind || (kind === "book" && mode === "project")} onClick={() => {
                if (mode === kind) return;
                setChapter(undefined);
                setMode(kind);
              }}>{t(kind === "book" ? isBook ? "uxexport.chapters" : "uxexport.text" : `fk070.${kind}`)}</button>
          ))}
        </div>}
        {!addressed && <label className="flex items-center gap-2 text-[12px]">
          {t("speech.exportScope")}
          <select value={chapter ?? ""} onChange={(e) => setChapter(e.target.value || undefined)}
            className={`${pickClass} min-w-0 flex-1`}>
            <option value="">{t(isBook ? "speech.exportWholeBook" : "uxexport.text")}</option>
            {missingChapter && <option value={chapter} disabled>{t("speech.exportChapterGone")}</option>}
            {project.chapters.map((c, i) => (
              <option key={c.id} value={c.id}>{t("speech.exportChapterOption", { n: (i + 1).toLocaleString(i18n.language), title: c.title })}</option>
            ))}
          </select>
        </label>}
        {mode === "blocks" && <div className="space-y-2 text-[12px]">
          <input type="search" className={pickClass} aria-label={t("fk070.filter")} placeholder={t("fk070.filter")}
            value={filter} onChange={e => setFilter(e.target.value)} />
          <button className={pickClass} onClick={() => setIds([])}>{t("fk070.clear", { n: ids.length.toLocaleString(i18n.language) })}</button>
          <div className="max-h-40 overflow-y-auto">
            {blocks.filter(b => b.label.toLowerCase().includes(filter.toLowerCase())).map(b => (
              <label className="flex items-center gap-2 py-1 break-all" key={b.id}>
                <input type="checkbox" value={b.id} checked={selected.has(b.id)}
                  onChange={e => setIds(e.target.checked ? [...ids, b.id] : ids.filter(id => id !== b.id))} />
                {b.label}
              </label>
            ))}
          </div>
        </div>}
        {mode === "range" && (["first", "last"] as const).map(edge => (
          <label key={edge} className="block text-[12px]">{t(`fk070.${edge}`)}
            <select name={edge} className={`${pickClass} w-full`} value={edge === "first" ? first : last}
              onChange={e => (edge === "first" ? setFirst : setLast)(e.target.value)}>
              <option value="">{t(`fk070.${edge}`)}</option>
              {blocks.map(b => <option key={b.id} value={b.id}>{b.label}</option>)}
            </select>
          </label>
        ))}
        {empty ? <p role="alert" className="text-[12px]">{t(mode === "blocks" || mode === "range" ? "fk070.invalid" : missingChapter ? "speech.exportChapterGone" : "speech.exportScopeEmpty")}</p>
          : problems === null && (checkError !== null ? (
            <>
              <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{checkError}</p>
              {nameEditor(false)}
              {nameEditor(true)}
              <button className={pickClass} disabled={busy} onClick={() => setRetry((n) => n + 1)}>{t("speech.exportCheckAgain")}</button>
            </>
          ) : <Loader2 size={16} className="animate-spin text-[var(--color-muted)]" />)}
        {problems?.length === 0 && readiness}
        {problems && problems.length > 0 && (
          <div role="alert" className="rounded-lg border border-[var(--color-warn)]/40 bg-[color-mix(in_oklab,var(--color-warn)_8%,transparent)] p-3 space-y-2">
            {readiness}
            {blocking > 0 && (allowUnvoiced || blocking > unvoiced.size) && <p className="text-[13px]">{t("speech.exportBlocked", { n: blocking.toLocaleString(i18n.language) })}</p>}
            {!blocking && tooLong && <p className="text-[13px]">{t("speech.exportDurationAllowed")}</p>}
            <ul className="text-[12px] text-[var(--color-muted)] space-y-0.5">
              {Object.entries(counts).map(([state, n]) => <li key={state}>{t(`speech.state_${state as ExportProblem["state"]}`)}: {n.toLocaleString(i18n.language)}</li>)}
            </ul>
            {problems.length === 1 && (
              <p className="text-[12px] break-words">{blocks.find(b => b.id === problems[0].block)?.label ?? problems[0].block}</p>
            )}
            {epub && unvoiced.size > 0 && <p className="text-[12px] text-[var(--color-muted)]">{t("speech.epubNeedsVoiced")}</p>}
            {repair.length > 0 && <button disabled={busy} onClick={() => onVoiceMissing(repair)} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold"><Sparkles size={13} />{t("speech.voiceTheMissing")}</button>}
            {voiced === 0 && <button type="button" disabled={busy || packing} className={`${pickClass} block font-semibold`}
              onClick={() => {
                projectButton.current!.focus();
                setOutputKind("pack");
              }}>{t("r34export.editable")}</button>}
            {counts.failed > 0 && <p className="text-[12px] text-[var(--color-muted)]">{t("speech.exportApproveHint")}</p>}
            {tooLong && (
              <label className="flex items-center gap-2 text-[12px] cursor-pointer">
                <input type="checkbox" checked={allowDuration} onChange={(e) => { resetOutput(); setAllowDuration(e.target.checked); }} className="w-4 h-4 accent-[var(--color-accent)]" />{t("speech.allowDuration")} <Hint text={t("hint.allowDuration")} />
              </label>
            )}
            {!epub && voiced > 0 && unvoiced.size > 0 && (
              <label className="flex items-center gap-2 text-[12px] cursor-pointer">
                <input name="skipUnvoiced" type="checkbox" checked={allowUnvoiced} onChange={(e) => { resetOutput(); setAllowUnvoiced(e.target.checked); }} className="w-4 h-4 accent-[var(--color-accent)]" />{t("speech.allowUnvoiced", { n: unvoiced.size.toLocaleString(i18n.language) })} <Hint text={t("hint.allowUnvoiced")} />
              </label>
            )}
          </div>
        )}
        {currentCheck?.check && !result && !busy && <ExportSources sources={currentCheck.check.sources} changed={currentCheck.sourcesChanged} />}
        {problems && voiced > 0 && !epub && (
          <>
            <div className="flex flex-wrap items-center gap-1.5" role="radiogroup" aria-label={t("speech.format")}>
              {EXPORT_FORMATS.map((f) => (
                <button key={f} role="radio" aria-checked={format === f} onClick={() => { if (format === f) return; resetOutput(); setAllowUnvoiced(false); setFormat(f); setRate(0); setBits(0); setKbps(0); }}
                  className={`px-3 py-1.5 rounded-lg border text-[12px] font-semibold uppercase disabled:opacity-50 ${format === f ? "border-[var(--color-accent)] text-[var(--color-accent)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>{f}</button>
              ))}
              <Hint text={t("hint.exportFormat")} />
            </div>
            <details open={addressed} className="space-y-3 text-[12px]">
            <summary className="cursor-pointer font-semibold">{t("uxexport.advanced")}</summary>
            <fieldset className="flex flex-wrap items-center gap-2 text-[12px]">
              <legend className="sr-only">{t("speech.quality")}</legend>
              <label className="inline-flex items-center gap-1.5">{t("speech.rate")}
                <select value={rate} disabled={epub} onChange={(e) => { resetOutput(); setRate(Number(e.target.value)); }} className={pickClass}>
                  <option value={0}>{t("speech.qualityAuto")}</option>
                  {(format === "mp3" ? [32000, 44100, 48000] : [16000, 22050, 24000, 32000, 44100, 48000]).map((r) => <option key={r} value={r}>{t("speech.rateKhz", { v: (r / 1000).toLocaleString(i18n.language) })}</option>)}
                </select>
              </label>
              {(format === "wav" || format === "flac") && (
                <label className="inline-flex items-center gap-1.5">{t("speech.bits")}
                  <select value={bits} disabled={epub} onChange={(e) => { resetOutput(); setBits(Number(e.target.value)); }} className={pickClass}>
                    <option value={0}>{t("speech.qualityAuto")}</option>
                    {(format === "wav" ? [16, 24, 32] : [16, 24]).map((b) => <option key={b} value={b}>{b === 32 ? t("speech.bitsFloat") : b}</option>)}
                  </select>
                </label>
              )}
              {format !== "wav" && format !== "flac" && (
                <label className="inline-flex items-center gap-1.5">{t("speech.kbps")}
                  <select value={kbps} disabled={epub} onChange={(e) => { resetOutput(); setKbps(Number(e.target.value)); }} className={pickClass}>
                    <option value={0}>{t("speech.qualityAuto")}</option>
                    {[96, 128, 160, 192, 256, 320].map((k) => <option key={k} value={k}>{k}</option>)}
                  </select>
                </label>
              )}
              <Hint text={t("hint.exportQuality")} />
            </fieldset>
            <label className="flex items-center gap-2 text-[12px] cursor-pointer">
              <input type="checkbox" checked={perBlock} onChange={(e) => { resetOutput(); setAllowUnvoiced(false); setPerBlock(e.target.checked); }} className="w-4 h-4 accent-[var(--color-accent)] disabled:opacity-50" />{t("speech.perBlock")} <Hint text={t("hint.perBlock")} />
            </label>
            {!perBlock && (
              <label className="flex flex-wrap items-center gap-2 text-[12px]">{t("speech.parts")}
                <select value={split} disabled={epub} onChange={(e) => { resetOutput(); (chapter === undefined ? setPartMinutes : setChapterMinutes)(Number(e.target.value)); }} className="bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] disabled:opacity-50">
                  {PART_MINUTES.map((m) => <option key={m} value={m} disabled={chapter !== undefined && m === -1}>{m === -1 ? t("speech.partsChapters") : m ? t("speech.partsEvery", { h: m / 60 }) : t("speech.partsNone")}</option>)}
                </select>
                <Hint text={t("speech.partsHint")} />
              </label>
            )}
            {chapter === undefined && (mode === "book" || mode === "project") &&
              <label className="flex items-center gap-2">
                <input type="checkbox" name="customFolder" checked={mode === "project"}
                  onChange={e => setMode(e.target.checked ? "project" : "book")} />
                {t("uxexport.custom")}
              </label>}
            {addressed ? <div className="space-y-2 text-[12px]">
              <label className="block">{t(perBlock ? "speech.clipName" : "speech.exportName")}
                <Hint text={t(perBlock ? "speech.clipNameHint" : "speech.exportNameHint")} />
                <input name="template" className={`${pickClass} w-full`} value={template}
                  placeholder={perBlock ? clipName : exportName} onChange={e => setTemplate(e.target.value)} />
              </label>
              <label className="block">{t("fk070.folder")}
                <input name="subfolder" className={`${pickClass} w-full`} value={subfolder}
                  aria-invalid={invalidFolder} onChange={e => setSubfolder(e.target.value)} />
              </label>
              {!invalidFolder && <p>{t("fk070.rules")}</p>}
            </div> : nameEditor(perBlock)}
            {!perBlock && (
              <label className="flex items-start gap-2 text-[12px] cursor-pointer">
                <input type="checkbox" checked={withStems} disabled={epub} onChange={(e) => { resetOutput(); setWithStems(e.target.checked); }} className="mt-0.5 w-4 h-4 accent-[var(--color-accent)] disabled:opacity-50" />
                <span>{t("speech.stems")} <Hint text={t("speech.stemsHint")} /></span>
              </label>
            )}
            </details>
            {invalidFolder && <p role="alert" className="text-[12px] text-[var(--color-warn)]">{t("fk070.rules")}</p>}
          </>
        )}
        {problems && voiced > 0 && blocking === 0 && (
          <>
            {book && (
              <div className="rounded-lg border border-[var(--color-accent)]/40 p-3 space-y-2">
                <div role="status" className="space-y-1">
                  <p className="text-[12px] font-semibold break-all">{t("speech.epubDone", { file: book.file })}</p>
                  <p className="text-[12px]">{t("speech.epubDuration", { time: clock(book.duration) })}</p>
                  <p className="text-[12px]">{t("speech.epubSync", { sync: t(`speech.epubSync_${book.sync}`) })}</p>
                  {book.sync !== "word" && <p className="text-[11px] text-[var(--color-muted)]">{t("speech.epubPhraseLimit")}</p>}
                </div>
                <div className="space-y-1.5">
                  <FileActions pid={pid} file={book.file} primary />
                  <FileActions pid={pid} file={book.manifest} label={t("speech.epubManifest", { file: book.manifest })} />
                </div>
              </div>
            )}
            {activeJob && <div className="flex gap-2 items-center">
              <progress aria-label={t("speech.exportTitle")} max={100} value={activeJob.percent} />
              <button className={pickClass} disabled={activeJob.stopping} onClick={() => void stop()}>{t("fk070.stop")}</button>
            </div>}
            {plan && <div className="space-y-1 text-[12px]">
              <p role="status">{t("fk070.ready", { n: plan.ready.size.toLocaleString(i18n.language), total: plan.total.toLocaleString(i18n.language) })}</p>
              {!busy && Array.from({ length: plan.total }, (_, i) => i + 1).filter(n => !plan.ready.has(n)).map(n =>
                <button className={pickClass} key={n} value={n} onClick={retryPart}>{t("fk070.retry", { n: n.toLocaleString(i18n.language) })}</button>)}
            </div>}
            {!plan && reportActions}
            {(result || plan) && allFiles.size > 0 && (
              <div className="space-y-1.5">
                {clips && !plan && <p className="text-[12px]">{t("speech.clipsDone", { n: clips.length })}</p>}
                {clips && audioResult?.recipe && <FileActions pid={pid} file={audioResult.recipe} label={t("speech.saveRecipe")} />}
                {audioResult?.skipped != null && <p className="text-[12px]">{t("speech.exportSkippedResult", { n: audioResult.skipped.toLocaleString(i18n.language) })}</p>}
                {allFiles.size > 1 && (
                  <button onClick={() => void saveAll()} disabled={busy} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold disabled:opacity-40">
                    {busy ? <Loader2 size={13} className="animate-spin" /> : <FolderInput size={13} />}{t("speech.saveAllToFolder", { n: allFiles.size })}
                  </button>
                )}
                {savedFolder && <p className="text-[11px] text-[var(--color-muted)] break-all">{t("files.savedTo", { path: savedFolder })}</p>}
              </div>
            )}
            <p className="text-[12px] text-[var(--color-muted)]">{t("speech.exportLoudness", { preset: t(`speech.loudness_${project.settings.loudness}`) })}</p>
            {parts.length > 0 && (
              <div className="space-y-1.5">
                <ol tabIndex={0} aria-label={t("speech.exportOutputs")} className="space-y-3 max-h-[55vh] overflow-y-auto">
                  {parts.map((part, k) => {
                    const sourceNumber = part.chapter_number ?? (chapterIndex >= 0 ? chapterIndex + 1 : undefined);
                    const ordinal = part.part_number ?? (chapterIndex >= 0 && parts.length > 1 ? k + 1 : undefined);
                    const number = ordinal ?? sourceNumber ?? k + 1;
                    return (
                      <li key={part.file} className="space-y-1">
                        <p className="text-[12px] break-all">
                          {ordinal && sourceNumber && <span className="block">{t("speech.exportChapterOption", {
                            n: sourceNumber.toLocaleString(i18n.language),
                            title: part.chapter_title ?? project.chapters[sourceNumber - 1]?.title ?? "",
                          })}</span>}
                          {part.duration !== undefined && Number.isFinite(part.duration) && t("speech.partN", { n: number.toLocaleString(i18n.language), time: clock(part.duration) })} {part.file}
                        </p>
                        <FileActions pid={pid} file={part.file} primary={k === 0} />
                        {plan?.retried && plan.ready.get(plan.retried)?.file === part.file && reportActions}
                        {part.acx ? <AcxChecks report={part.acx} /> :
                          showAcx &&
                            <p role="status" className="text-[12px]">{t("speech.acxUnavailable")}</p>}
                        {part.chapters && <FileActions pid={pid} file={part.chapters} label={t("speech.saveChapters")} />}
                        {subtitles(part).map((f) => <FileActions key={f} pid={pid} file={f} label={t("speech.saveSubs", { ext: f.slice(f.lastIndexOf(".")) })} />)}
                        {part.table && <FileActions pid={pid} file={part.table} label={t("speech.saveTable")} />}
                        {part.player && <FileActions pid={pid} file={part.player} label={t("speech.savePlayer")} />}
                        {part.timings && <FileActions pid={pid} file={part.timings} label={t("speech.saveTimings")} />}
                        {part.recipe && <FileActions pid={pid} file={part.recipe} label={t("speech.saveRecipe")} />}
                      </li>
                    );
                  })}
                </ol>
                {joined?.stems && <FileActions pid={pid} file={joined.stems} label={t("speech.saveStems")} />}
                {joined?.stems_float && <FileActions pid={pid} file={joined.stems_float} label={joined.stems_float} />}
                {joined?.manifest && <FileActions pid={pid} file={joined.manifest} label={t("speech.saveManifest")} />}
              </div>
            )}
            {!joined && !book && !plan && (
              <button onClick={() => void run()} disabled={busy || invalidFolder}
                aria-label={t("speech.exportRun") + " · " + outputFormat}
                data-format={outputFormat}
                className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40 after:content-[attr(data-format)]">
                {busy ? <Loader2 size={14} className="animate-spin" /> : <Download size={14} />}{t("speech.exportRun")}
              </button>
            )}
            {shown("export")}
          </>
        )}
        </>}
        <div hidden={!transfer} className="pt-3 border-t border-[var(--color-border)] space-y-2">
          <h3 className="text-[12px] font-semibold">{t("speech.packTitle")}</h3>
          <div className="flex flex-wrap gap-2">
            <button className={pickClass} aria-pressed={!personal} disabled={packing}
              onClick={() => setPersonal(false)}>{t("personalCopy.portable")}</button>
            <button className={pickClass} aria-pressed={personal} disabled={packing}
              onClick={() => setPersonal(true)}>{t("personalCopy.title")}</button>
          </div>
          {personal ? <PersonalArchive key={pid} pid={pid} project={project} flush={flush} /> : <>
          <p className="text-[12px] font-semibold">{t("r34export.defaults")}</p>
          <p className="text-[12px] text-[var(--color-muted)]">{t("publicPack.contents")}</p>
          <label className="flex items-center gap-2 text-[12px] cursor-pointer">
            <input type="checkbox" name="publicAudio" disabled={packing} checked={withAudio} onChange={(e) => { setAudioChoice({ project, enabled: e.target.checked }); setPack(null); }} className="w-4 h-4 accent-[var(--color-accent)]" />{t("publicPack.audio")}
          </label>
          {pack?.project === project ? (
            <FileActions pid={pid} file={pack.file} />
          ) : (
            <button onClick={() => void runPack()} disabled={packing} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] font-medium hover:border-[var(--color-accent)] disabled:opacity-40">
              {packing ? <Loader2 size={13} className="animate-spin" /> : <Package size={13} />}{t("speech.packRun")}
            </button>
          )}
          {shown("pack")}
          </>}
        </div>
        <details key={JSON.stringify([pid, chapter])} onToggle={(e) => {
          const details = e.currentTarget;
          const ticket = ++fileListGeneration.current;
          if (!details.open) return;
          const isCurrent = () => ticket === fileListGeneration.current && details.isConnected && details.open;
          setFailure(current => current?.at === "files" ? null : current);
          setFiles(null);
          speechApi.exports(pid).then((r) => {
            if (isCurrent()) setFiles(r.files);
          }, (er: unknown) => {
            if (isCurrent()) setError(errorText(er), "files");
          });
        }} className="pt-3 border-t border-[var(--color-border)]">
          <summary tabIndex={0} className="cursor-pointer text-[12px] font-semibold">{t("files.title")}</summary>
          <ul tabIndex={0} aria-label={t("files.title")} className="mt-2 space-y-1.5 max-h-48 has-[[role=menu]]:max-h-[55vh] overflow-y-auto">
            {files?.length === 0 && <li className="text-[11px] text-[var(--color-muted)]">{t("files.none")}</li>}
            {files?.map((f) => <li key={f.file}><FileActions pid={pid} file={f.file} label={f.file} /></li>)}
          </ul>
          {shown("files")}
        </details>
      </div>
      </div>
    </div>
  );
}
