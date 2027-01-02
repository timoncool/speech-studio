import { switchTab } from "../../lib/sourceTabs";
import { useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import FieldDictation from "../FieldDictation";
import { AudioLines, Captions, Files, FlaskConical, FolderDown, FolderOpen, Library, Loader2, Mic2, MoreHorizontal, SquarePen, Trash2, Type } from "lucide-react";
import BookImport, { FileBlockField } from "./BookImport";
import { blockOptions, readBlockLimit } from "../../lib/fileBlockLimit";
import PodcastWriter from "./PodcastWriter";
import { speechApi, type BookPreview, type ProjectCard } from "../../lib/speech";
import { useBookPreview } from "../../lib/bookOperation";
import { errorText } from "../../lib/voices";
import { useRecentProjects } from "../../lib/useRecentProjects";
import { named } from "../../lib/a11y";
import VoicePicker from "./VoicePicker";
import { LANG_CHOICES } from "./langs";
import { isCloudEngine, useEngines } from "../../lib/engines";
import { api, ApiError, useSpeechChoice } from "../../lib/api";
import { CLOUD_ENGINE_NAMES, askCloud } from "../../lib/cloudConsent";
import BatchList, { type BatchItem } from "../BatchList";
import RenderLibrary from "./RenderLibrary";
import QuickSpeak, { SpeechEngineSelect } from "./QuickSpeak";
import type { ExportFormat } from "../../lib/speech";
import Hint from "../Hint";
import UndoToast from "../UndoToast";
import DramaIpaCorpus from "./DramaIpaCorpus";
import { exportAudioFiles, exportGuardMessage } from "../../lib/projectExportGuard";

const FORMATS: ExportFormat[] = ["mp3", "wav", "flac", "ogg", "m4a"];
const CORPUS_SETS = ["ru_hard", "ru_acting", "zh_acting", "ru_prosody", "ru_drama_ipa"] as const;
type Corpus = (typeof CORPUS_SETS)[number] | "zh_acting_holdout";

const pick = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2 py-1.5 text-[12px]";
const start = "flex items-start gap-2.5 text-left rounded-lg border border-[var(--color-border)] bg-[var(--color-surface)] px-3 py-2.5 hover:border-[var(--color-accent)] disabled:opacity-40 transition-colors";
type Way = "text" | "files" | "book" | "subs" | "podcast" | "more";
const WAYS: { id: Way; icon: typeof Type }[] = [
  { id: "text", icon: Type },
  { id: "files", icon: Files },
  { id: "book", icon: Library },
  { id: "subs", icon: Captions },
  { id: "podcast", icon: Mic2 },
  { id: "more", icon: MoreHorizontal },
];
const WAY = "speech.start.way";

function batchSettingsTarget(error: unknown, engine: string, unavailable?: string | null) {
  const message = errorText(error);
  const code = error instanceof ApiError ? error.code : message;
  if (code === "no_key") return "cloud:key";
  if (message !== unavailable && !/^(?:no_device|unknown_engine|(?:engine|model|tts)_(?:missing|unavailable|not_ready|not_installed))\b/i.test(code)
    && !/(?:engine|model|движок|модель).{0,60}(?:unavailable|not available|not installed|not found|missing|недоступ|не установлен|не найден)/i.test(message)) return undefined;
  if (CLOUD_ENGINE_NAMES[engine]) return "cloud";
  return `models:${engine === "supertonic" ? "supertonic3" : engine}`;
}

function savedWay(): Way {
  try {
    const v = localStorage.getItem(WAY);
    return WAYS.some((w) => w.id === v) ? (v as Way) : "text";
  } catch {
    return "text";
  }
}

const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-3 py-2 text-[13px] focus:border-[var(--color-accent)] focus:outline-none";

async function readSpeechProjects(signal: AbortSignal) {
  const { projects } = await speechApi.list(signal);
  signal.throwIfAborted();
  return projects.filter((p) => p.kind === "speech");
}

function BookStart({ onPreview }: { onPreview: (book: BookPreview) => void }) {
  const { t } = useTranslation();
  const bookFile = useRef<HTMLInputElement>(null);
  const [filename, setFilename] = useState("");
  const { start: preview, cancel, phase, error } = useBookPreview();
  const openBook = async (file: File) => {
    setFilename(file.name);
    const book = await preview(file);
    if (book) onPreview(book);
  };
  return (
    <div className="grid gap-2">
      <button onClick={() => bookFile.current?.click()} className={start}><Library size={15} className="mt-0.5 shrink-0 text-[var(--color-accent)]" /><span><span className="block text-[13px] font-medium">{t("book.open")}</span><span className="block text-[11px] text-[var(--color-muted)]">{t("book.openHint")}</span></span></button>
      <input ref={bookFile} type="file" accept=".epub,.fb2,.pdf,.docx,.html,.htm,.md,.txt" hidden onChange={(e) => { const f = e.target.files?.[0]; e.target.value = ""; if (f) void openBook(f); }} />
      {phase && (
        <div className="flex items-center gap-2 text-[12px]">
          <span role="status" className="break-all">
            {filename} · {phase === "uploading" ? t("listen.uploading") : phase === "processing" ? t("book.processing") : phase === "canceling" ? t("jobs.cancelling") : t("jobs.state.cancelled")}
          </span>
          {phase !== "cancelled" && <button disabled={phase === "canceling"} onClick={() => void cancel()} className="ml-auto text-[var(--color-accent)] underline">{t("common.cancel")}</button>}
        </div>
      )}
      {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
    </div>
  );
}

/** Speech's start: a new project from a text, and the projects made before. */
export default function ProjectsHome({ onOpen }: { onOpen: (pid: string) => void }) {
  const { t, i18n } = useTranslation();
  const [name, setName] = useState("");
  const [text, setText] = useState("");
  const area = useRef<HTMLTextAreaElement>(null);
  const [split, setSplit] = useState<"paragraphs" | "lines" | "blank" | "markers">("paragraphs");
  const [textLimit, setTextLimit] = useState(() => readBlockLimit("text"));
  const textOptions = useMemo(() => blockOptions(textLimit, split), [textLimit, split]);
  // the files panel cuts each file into blocks, so it offers no chapter-mark mode; its own state keeps the text panel's
  // choice from deciding how an imported file is cut
  const [filesSplit, setFilesSplit] = useState<"paragraphs" | "lines" | "blank">("paragraphs");
  const [limit, setLimit] = useState(() => readBlockLimit("files"));
  const options = useMemo(() => blockOptions(limit, filesSplit), [limit, filesSplit]);
  const importing = useRef(false);
  const txtFiles = useRef<HTMLInputElement>(null);
  const batchFiles = useRef<HTMLInputElement>(null);
  const chaptersDescription = useId();
  const batchDescription = useId();
  const [batch, setBatch] = useState<BatchItem[] | null>(null);
  const [batchRunning, setBatchRunning] = useState(false);
  const [batchSource, setBatchSource] = useState<{
    files: File[]; engine: string; voice: string | null; lang: string;
    split: typeof filesSplit; block_chars?: number;
  } | null>(null);
  const stopBatch = useRef(false);
  const [stopping, setStopping] = useState(false);
  const [batchIssues, setBatchIssues] = useState<Record<string, { name: string; message: string }>>({});
  // Only a partial copy is resumable. "Save all" after success starts a new export.
  const [retryCopy, setRetryCopy] = useState<{ folder: string; saved: Set<string> } | null>(null);
  const [batchNumber, setBatchNumber] = useState(0);
  const [batchSaving, setBatchSaving] = useState(false);
  const batchSavingRef = useRef(false);
  const [format, setFormat] = useState<ExportFormat>("mp3");
  const [voice, setVoice] = useState<string | null>(null);
  const choice = useSpeechChoice(useEngines(), isCloudEngine, "speech.start.macEngine");
  const { engine, blocked } = choice;
  const [lang, setLang] = useState("auto");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { projects, loadError, load, removed: projectRemoved } = useRecentProjects(readSpeechProjects);
  const [projectFind, setProjectFind] = useState("");
  const [renderFind, setRenderFind] = useState("");
  const [tab, setTab] = useState<"projects" | "renders">("projects");
  const projectsTab = useRef<HTMLButtonElement>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const find = tab === "renders" ? renderFind : projectFind;
  const setFind = tab === "renders" ? setRenderFind : setProjectFind;
  const searchLabel = tab === "renders" ? t("renders.find") : t("speech.findProject");
  const showEmptySearch = tab === "renders" || (projects !== null && projects.length > 5);
  const query = projectFind.trim().toLowerCase();
  const shownProjects = query ? projects?.filter(p => p.name?.toLowerCase().includes(query)) : projects;
  const clearSearch = () => {
    setFind("");
    (showEmptySearch ? searchInput : projectsTab).current?.focus();
  };
  const [removed, setRemoved] = useState<ProjectCard | null>(null);
  const remove = async (card: ProjectCard) => {
    if (batchSavingRef.current) return;
    try {
      await speechApi.remove(card.pid);
      projectRemoved(card.pid);
      setRemoved(card);
    } catch (e) { setError(errorText(e)); }
  };
  const packFile = useRef<HTMLInputElement>(null);
  const [imported, setImported] = useState<{ project_id: string; voices_added: string[] } | null>(null);
  const subsFile = useRef<HTMLInputElement>(null);
  const [subtitle, setSubtitle] = useState<{ filename: string; error?: string } | null>(null);
  const [book, setBook] = useState<BookPreview | null>(null);
  const [podcast, setPodcast] = useState<boolean | null>(null);
  const [quickBusy, setQuickBusy] = useState(false);
  const createDescription = useId();
  const focusText = useRef(false);
  const [corpus, setCorpus] = useState<Corpus>("ru_hard");
  const holdout = corpus === "zh_acting_holdout";
  const corpusSet = holdout ? "zh_acting" : corpus;
  const corpusHintId = useId();
  const holdoutHintId = useId();
  const [corpusBusy, setCorpusBusy] = useState(false);
  const [corpusError, setCorpusError] = useState<string | null>(null);
  const corpusRequest = useRef<symbol | null>(null);
  useLayoutEffect(() => () => { corpusRequest.current = null; }, []);
  const [way, setWay] = useState<Way>(savedWay);
  useLayoutEffect(() => {
    if (way === "text" && focusText.current) {
      focusText.current = false;
      area.current?.focus();
    }
  }, [way]);
  const engineName = choice.engines?.find(item => item.id === engine)?.name || engine || t("appleSetup.choose");
  const splitLabel = {
    paragraphs: t("speech.splitParagraphs"), blank: t("speech.splitBlank"),
    lines: t("speech.splitLines"), markers: t("speech.splitMarkers"),
  }[split];
  const pickWay = (next: Way, focusEditor = true) => {
    if (batchSavingRef.current) return;
    focusText.current = next === "text" && focusEditor;
    if (way === "more" && next !== way) {
      if (corpus === "ru_drama_ipa") setCorpus("ru_hard");
      corpusRequest.current = null;
      setCorpusBusy(false);
      setCorpusError(null);
    }
    setWay(next);
    try { localStorage.setItem(WAY, next); } catch { /* the pick holds for this screen only */ }
  };
  const openSubs = async (f: File) => {
    if (busy || importing.current || batchSavingRef.current) return;
    const filename = f.name;
    if (!/\.(srt|vtt|ass|ssa)$/i.test(filename) || !f.size) {
      setSubtitle({ filename, error: t("uxsources.invalid") });
      return;
    }
    importing.current = true;
    setSubtitle({ filename });
    setBusy(true);
    setError(null);
    try {
      const result = await speechApi.fromSubtitles(f, name.trim() || undefined);
      if (!result?.project_id?.trim()) throw new Error(t("uxsources.invalid"));
      onOpen(result.project_id);
    } catch (e) {
      setSubtitle({ filename, error: errorText(e) });
    } finally {
      importing.current = false;
      setBusy(false);
    }
  };
  const openPack = async (f: File) => {
    if (busy || importing.current || batchSavingRef.current) return;
    importing.current = true;
    setImported(null);
    setBusy(true);
    setError(null);
    try {
      const result = await speechApi.importPackage(f);
      if (!result?.project_id?.trim() || !Array.isArray(result.voices_added)) throw new ApiError("invalid_response", "speechproj");
      setImported(result);
      void load();
    } catch (e) {
      setError(errorText(e));
    } finally {
      importing.current = false;
      setBusy(false);
    }
  };

  const readText = async (file: File) => {
    const content = await file.text();
    if (!content.trim()) throw new Error(t("speech.emptyImportFile", { name: file.name }));
    return content;
  };
  const createFileProject = async (body: Parameters<typeof speechApi.create>[0]) => {
    const result = await speechApi.create(body);
    if (typeof result?.project_id !== "string" || !result.project_id.trim()) throw new ApiError("invalid_response", "project_id");
    return result.project_id;
  };
  const createFromFiles = async (list: FileList) => {
    if (blocked || !options || importing.current || busy || batchSavingRef.current || !list.length) return;
    importing.current = true;
    setBusy(true);
    setError(null);
    try {
      const files = await Promise.all([...list].map(async (f) => ({ name: f.name, text: await readText(f) })));
      onOpen(await createFileProject({ name: name.trim() || undefined, text: "", voice, lang, files, split: filesSplit, engine, ...options }));
    } catch (e) { setError(errorText(e)); } finally {
      importing.current = false;
      setBusy(false);
    }
  };
  /** Every text file becomes its own project with the settings above and is voiced, one after another. */
  const runBatch = async (list?: FileList) => {
    if (importing.current || busy || batchSavingRef.current) return;
    if (list && (blocked || !options || !list.length)) return;
    const source = list ? { files: [...list], engine, voice, lang, split: filesSplit, ...options } : batchSource;
    if (!source) return;
    const { files, ...settings } = source;
    const previous = list ? null : batch;
    importing.current = true;
    stopBatch.current = false;
    setStopping(false);
    setError(null);
    setBatchRunning(true);
    try {
      const provider = CLOUD_ENGINE_NAMES[settings.engine];
      if (provider && !(await askCloud("speech", provider))) return;
      if (!previous) {
        setBatchSource(source);
        setBatchIssues({});
        setRetryCopy(null);
      }
      const queue: BatchItem[] = files.map((f, i) => {
        const item = previous?.[i];
        return item?.status === "done" ? item : { name: f.name, status: "queued", pct: 0, pid: item?.pid ?? null, files: [] };
      });
      setBatch(queue);
      setBatchNumber((n) => n + 1);
      await voiceFiles(files, settings, queue);
      void load();
    } catch (e) { setError(errorText(e)); } finally {
      importing.current = false;
      setBatchRunning(false);
    }
  };
  const voiceFiles = async (files: File[], settings: Omit<NonNullable<typeof batchSource>, "files">, queue: BatchItem[]) => {
    const unavailable = choice.engines?.find(item => item.id === settings.engine)?.unavailable;
    for (const [i, f] of files.entries()) {
      if (stopBatch.current) break;
      if (queue[i].status === "done") continue;
      const upd = (patch: Partial<BatchItem>) => setBatch((xs) => xs && xs.map((x, j) => (j === i ? { ...x, ...patch } : x)));
      try {
        upd({ status: "working", pct: 0 });
        const pid = queue[i].pid ?? await createFileProject({ name: f.name.replace(/\.[^.]+$/, ""), text: await readText(f), ...settings });
        upd({ pid });
        const { job_id } = await speechApi.synth(pid, {});
        const result = (await api.watchJob(job_id, (e) => { if (e.type === "progress") upd({ pct: e.pct ?? 0, detail: e.msg || undefined }); })) as { failed?: { error: string }[] };
        if (result.failed?.length) {
          const reason = result.failed[0].error;
          const settingsTarget = result.failed.every(block => block.error === reason)
            ? batchSettingsTarget(reason, settings.engine, unavailable) : undefined;
          upd({ status: "error", settingsTarget, error: settingsTarget ? reason : t("batch.blocksFailed", { n: result.failed.length, error: reason }) });
        }
        else upd({ status: "done", pct: 100, detail: undefined });
      } catch (e) {
        if (e instanceof Error && e.name === "JobCancelledError") {
          upd({ status: "error", error: t("jobs.state.cancelled") });
          break;
        }
        upd({ status: "error", error: errorText(e), settingsTarget: batchSettingsTarget(e, settings.engine, unavailable) });
      }
    }
  };
  /** Exports every voiced project of the batch in one format and copies the files into one folder. */
  const saveBatch = async () => {
    if (batchSavingRef.current || importing.current) return null;
    batchSavingRef.current = true;
    setBatchSaving(true);
    const savingFormat = format;
    let folder = retryCopy?.folder;
    const saved = new Set(retryCopy?.saved);
    let copied = 0;
    try {
      for (const [i, it] of (batch ?? []).entries()) {
        const pid = it.pid;
        if (it.status !== "done" || !pid || saved.has(pid)) continue;
        setBatch((xs) => xs && xs.map((x, j) => (j === i ? { ...x, status: "working", pct: 0, detail: t("batch.exporting") } : x)));
        try {
          let check;
          try { check = await speechApi.exportCheck(pid); }
          catch {
            setBatchIssues((old) => ({ ...old, [pid]: { name: it.name, message: t("projectExportGuard.checkFailed") } }));
            continue;
          }
          if (check.problems.length) {
            const summary = exportGuardMessage(check.problems, (state) => t(`speech.state_${state}`));
            setBatchIssues((old) => ({ ...old, [pid]: { name: it.name, message: t("projectExportGuard.blocked", { n: summary.count, states: summary.states }) } }));
            continue;
          }
          const { job_id } = await speechApi.export(pid, savingFormat);
          const result = await api.watchJob(job_id, () => undefined);
          const files = exportAudioFiles(result);
          if (!files.length) throw new Error("missing_export_result");
          const out = await speechApi.exportsToFolder(pid, files, folder);
          if (!out.folder) {
            setBatchIssues((old) => ({ ...old, [pid]: { name: it.name, message: t("projectExportGuard.folderCancelled") } }));
            break;
          }
          folder = out.folder;
          if (out.copied === files.length) {
            copied += out.copied;
            saved.add(pid);
            setBatchIssues((old) => { const next = { ...old }; delete next[pid]; return next; });
          } else {
            setBatchIssues((old) => ({ ...old, [pid]: { name: it.name, message: t("projectExportGuard.exportFailed") } }));
          }
        } catch {
          setBatchIssues((old) => ({ ...old, [pid]: { name: it.name, message: t("projectExportGuard.exportFailed") } }));
        } finally {
          setBatch((xs) => xs && xs.map((x, j) => (j === i ? { ...x, status: "done", pct: 100, detail: undefined } : x)));
        }
      }
      const outstanding = batch?.some((item) => !item.pid || !saved.has(item.pid));
      setRetryCopy(outstanding && folder && saved.size ? { folder, saved } : null);
      return folder && copied ? { folder, copied } : null;
    } finally {
      batchSavingRef.current = false;
      setBatchSaving(false);
    }
  };
  const draft = { name: name.trim() || undefined, text, voice, lang, split, engine, ...textOptions };
  const create = async () => {
    if (blocked || busy || quickBusy || batchSavingRef.current || !textOptions) return;
    setBusy(true);
    setError(null);
    try {
      onOpen(await createFileProject(draft));
    } catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  const createCorpus = async () => {
    if (corpus === "ru_drama_ipa" || blocked || busy || batchSavingRef.current || corpusRequest.current) return;
    const request = Symbol();
    corpusRequest.current = request;
    setCorpusBusy(true);
    setCorpusError(null);
    try {
      const body = { text: "", corpus, voice, engine };
      const result = await speechApi.create(corpus === "ru_hard" ? body : {
        ...body, name: holdout ? t("speech.corpusMandarinHoldout") : t(`speech.corpusSets.${corpusSet}`),
      });
      if (corpusRequest.current !== request) return;
      if (!result.project_id) throw new ApiError("invalid_response", "project_id");
      onOpen(result.project_id);
    } catch (e) {
      if (corpusRequest.current === request) setCorpusError(errorText(e));
    } finally {
      if (corpusRequest.current === request) {
        corpusRequest.current = null;
        setCorpusBusy(false);
      }
    }
  };
  const when = (s: number) => new Date(s * 1000).toLocaleString(i18n.language, { dateStyle: "medium", timeStyle: "short" });

  return (
    <main className="flex-1 min-h-0 overflow-y-auto">
      <div className="max-w-5xl mx-auto px-6 py-8 grid gap-8 lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
        <fieldset disabled={batchSaving} className="contents">
        <section aria-labelledby="new-title" className="min-w-0 space-y-3">
          <h1 id="new-title" className="text-xl font-bold tracking-tight flex items-center gap-2"><AudioLines size={20} className="text-[var(--color-accent)]" />{t("uxhome.title")}</h1>
          <div role="tablist" aria-label={t("speech.ways")} className="studio-tabs flex flex-wrap gap-1 rounded-xl border border-[var(--color-border)] bg-[var(--color-surface-2)] p-1">
            {WAYS.map(({ id, icon: Icon }) => (
              <button key={id} role="tab" data-source={id} id={`speech-way-${id}`} aria-selected={way === id} aria-controls="speech-way-panel" disabled={batchSaving || quickBusy || (way === "subs" && busy)} onClick={() => pickWay(id)}
                tabIndex={way === id ? 0 : -1}
                onKeyDown={event => switchTab<Way>(event, next=>pickWay(next,false))}
                className={`flex-1 min-w-[5.5rem] inline-flex items-center justify-center gap-1.5 rounded-lg px-2 py-1.5 text-[12px] font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-accent)] ${way === id ? "bg-[var(--color-accent)] text-[var(--color-on-accent)] underline underline-offset-4" : "text-[var(--color-muted)] hover:text-[var(--color-text)] hover:bg-[var(--color-surface-2)]"}`}>
                <Icon size={14} />{t(`speech.way_${id}`)}
              </button>
            ))}
          </div>
          <div role="tabpanel" id="speech-way-panel" aria-labelledby={`speech-way-${way}`} className="space-y-3">
            {(way === "files" || way === "more") && (choice.mac || choice.error) && (
              <div className="text-[12px]">{t("speech.engine")}
                <SpeechEngineSelect choice={choice} className={pick} resetVoice={() => setVoice(null)} />
              </div>
            )}
            {way === "text" && (
              <>
              <div className="flex items-center gap-1 text-[12px]">
                {t("speech.text")} <Hint text={t("speech.markupHint")} />
                {!text.trim() && (
                  <button onClick={() => { setText(t("speech.sample")); setSplit("paragraphs"); area.current?.focus(); }} className="ml-auto text-[var(--color-accent)] hover:underline">{t("speech.sampleInsert")}</button>
                )}
              </div>
              <div className="dictation-field">
                <textarea ref={area} value={text} disabled={batchSaving} onChange={(e) => setText(e.target.value)} rows={9} placeholder={t("speech.textPlaceholder")} aria-label={t("speech.text")}
                  className={`${field} resize-y leading-relaxed min-h-[190px] text-sm`} />
                <FieldDictation inset area={area} value={text} onChange={setText} targetKey="new-project" lang={lang} disabled={busy || quickBusy || batchSaving} />
              </div>
                <label className="block min-w-0 text-[12px] text-[var(--color-muted)] space-y-1">
                  <span className="block">{t("speech.voice")} <Hint text={t("hint.newVoice")} /></span>
                  {choice.data && engine && <VoicePicker value={voice} onChange={setVoice} label={t("speech.voice")} engine={engine} className={pick} />}
                </label>
              {split === "lines" && <p className="text-[12px] text-[var(--color-muted)]">{t("uxsources.roles")}</p>}
              <details className="rounded-lg border border-[var(--color-border)] p-2" open={!textOptions || !!choice.error || !!choice.storageError || (choice.mac && blocked)}>
                <summary className="cursor-pointer text-[12px] wrap-anywhere">
                  {t("speech.engine")}: {engineName} · {t("speech.lang")}: {lang === "auto" ? t("speech.langAuto") : lang.toUpperCase()} · {splitLabel}
                </summary>
              <div className="mt-2 grid gap-2 sm:grid-cols-2">
                <label className="text-[11px] text-[var(--color-muted)] space-y-1">
                  <span className="block">{t("speech.engine")} <Hint text={t("hint.engine")} /></span>
                  <SpeechEngineSelect choice={choice} className={pick} resetVoice={() => setVoice(null)} />
                </label>
                <label className="text-[11px] text-[var(--color-muted)] space-y-1">
                  <span className="block">{t("speech.splitBy")} <Hint text={split === "markers" ? t("speech.splitMarkersHint") : t("speech.splitHint")} /></span>
                  <select value={split} onChange={(e) => setSplit(e.target.value === "lines" ? "lines" : e.target.value === "blank" ? "blank" : e.target.value === "markers" ? "markers" : "paragraphs")} className={pick}>
                    <option value="paragraphs">{t("speech.splitParagraphs")}</option>
                    <option value="blank">{t("oneInput.phrase")} · {t("speech.splitBlank")}</option>
                    <option value="lines">{t("oneInput.dialogue")} · {t("speech.splitLines")}</option>
                    <option value="markers">{t("speech.splitMarkers")}</option>
                  </select>
                </label>
                <label className="text-[11px] text-[var(--color-muted)] space-y-1">
                  <span className="block">{t("speech.lang")} <Hint text={t("hint.lang")} /></span>
                  <select value={lang} onChange={(e) => setLang(e.target.value)} className={pick}>
                    {LANG_CHOICES.map((l) => <option key={l} value={l}>{l === "auto" ? t("speech.langAuto") : l.toUpperCase()}</option>)}
                  </select>
                </label>
                <label className="text-[11px] text-[var(--color-muted)] space-y-1">
                  <span className="block">{t("speech.name")}</span>
                  <input value={name} disabled={batchSaving} onChange={(e) => setName(e.target.value)} placeholder={t("speech.namePlaceholder")} aria-label={t("speech.name")} className={pick} maxLength={120} />
                </label>
              </div>
              {split === "paragraphs" && <FileBlockField source="text" limit={textLimit} onChange={setTextLimit} />}
              </details>
              </>
            )}
              <QuickSpeak active={way === "text"} draft={draft} onOpen={onOpen} blocked={blocked || !textOptions || busy || batchRunning || batchSaving}
                busy={quickBusy} setBusy={setQuickBusy}>
                <button onClick={create} aria-label={t("uxhome.editor")} aria-describedby={createDescription} disabled={busy || quickBusy || batchSaving || blocked || !textOptions} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg border border-[var(--color-border)] text-[13px] font-semibold disabled:opacity-40">
                  <span id={createDescription} className="sr-only">{t("speech.create")}: {t("speech.newTitle")}</span>
                  {busy ? <Loader2 size={14} className="animate-spin" /> : <SquarePen size={14} />}{t("uxhome.editor")}
                </button>
              </QuickSpeak>
            {way === "files" && (
              <div className="space-y-3">
                <label className="block text-[11px] text-[var(--color-muted)] space-y-1">
                  <span>{t("speech.splitBy")} <Hint text={t("speech.filesChaptersHint")} /></span>
                  <select value={filesSplit} onChange={(e) => setFilesSplit(e.target.value === "lines" ? "lines" : e.target.value === "blank" ? "blank" : "paragraphs")} className={pick}>
                    <option value="paragraphs">{t("speech.splitParagraphs")}</option>
                    <option value="blank">{t("speech.splitBlank")}</option>
                    <option value="lines">{t("speech.splitLines")}</option>
                  </select>
                </label>
                {filesSplit === "paragraphs"
                  ? <FileBlockField source="files" limit={limit} onChange={setLimit} />
                  : <p className="text-[11px] text-[var(--color-muted)]">{filesSplit === "lines" ? t("speech.blockWholeLines") : t("speech.blockWholeBlank")}</p>}
                <div className="grid gap-2 sm:grid-cols-2">
                  <button onClick={() => txtFiles.current?.click()} disabled={blocked || !options || busy || batchRunning || batchSaving}
                    aria-label={t("r34import.chapters")} aria-describedby={chaptersDescription} className={start}>
                    <Files size={15} className="mt-0.5 shrink-0 text-[var(--color-accent)]" />
                    <span className="text-[13px] font-medium">{t("r34import.chapters")}
                      <span id={chaptersDescription} className="block text-[11px] text-[var(--color-muted)]">{t("r34import.editor")}</span>
                    </span>
                  </button>
                  <button onClick={() => batchFiles.current?.click()} disabled={blocked || !options || busy || batchRunning || batchSaving}
                    aria-label={t("r34import.separate")} aria-describedby={batchDescription} className={start}>
                    <FolderDown size={15} className="mt-0.5 shrink-0 text-[var(--color-accent)]" />
                    <span className="text-[13px] font-medium">{t("r34import.separate")}
                      <span id={batchDescription} className="block text-[11px] text-[var(--color-muted)]">
                        <span className="sr-only">{t("batch.speechOpen")}: </span>{t("r34import.queue")}
                      </span>
                    </span>
                  </button>
                </div>
              </div>
            )}
            {way === "book" && <BookStart onPreview={setBook} />}
            {way === "subs" && <div className="grid gap-2">
              <button onClick={() => subsFile.current?.click()} disabled={busy || batchRunning} className={start}>
                <Captions size={15} className="mt-0.5 shrink-0 text-[var(--color-accent)]" />
                <span className="text-[13px] font-medium">{t("speech.fromSubs")}
                  <span className="block text-[12px] text-[var(--color-muted)]">{t("uxsources.timing")}</span>
                </span>
              </button>
              {subtitle && <p role={subtitle.error ? "alert" : "status"} className="min-w-0 wrap-anywhere text-[12px]">
                {subtitle.filename}
                {subtitle.error && <span className="block text-[var(--color-warn)]">{subtitle.error}</span>}
              </p>}
            </div>}
            {way === "podcast" && <div className="grid gap-2 sm:grid-cols-2">
              <button onClick={() => { setSplit("lines"); setVoice(null); pickWay("text"); }} disabled={busy} className={start}>
                <SquarePen size={15} className="mt-0.5 shrink-0 text-[var(--color-accent)]" />
                <span className="text-[13px] font-medium">{t("uxsources.dialogue")}
                  <span className="block text-[12px] text-[var(--color-muted)]">{t("uxsources.roles")}</span>
                </span>
              </button>
              <button onClick={() => setPodcast(true)} disabled={busy} aria-haspopup="dialog" className={start}>
                <Mic2 size={15} className="mt-0.5 shrink-0 text-[var(--color-accent)]" />
                <span className="text-[13px] font-medium">{t("uxsources.topic")}
                  <span className="block text-[12px] text-[var(--color-muted)]">{t("podcast.openHint")}</span>
                </span>
              </button>
            </div>}
            {way === "more" && (
              <div className="grid gap-5">
                <button onClick={() => packFile.current?.click()} disabled={busy || corpusBusy} className={start}><FolderOpen size={15} className="mt-0.5 shrink-0 text-[var(--color-accent)]" /><span><span className="block text-[13px] font-medium">{t("speech.openPack")}</span><span className="block text-[11px] text-[var(--color-muted)]">{t("fk017.importHint")}</span></span></button>
                <fieldset className="col-span-full mt-2 min-w-0 space-y-2 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface)] p-3 text-[12px] leading-relaxed break-words">
                  <legend className="px-1 text-[13px] font-semibold">{t("uxsources.practice")} · {t("r34import.optional")}</legend>
                  <label className="block space-y-1">
                    <span className="block text-[13px] font-medium">{t("speech.corpusSet")}</span>
                    <select className={pick} value={corpusSet} disabled={busy || corpusBusy} aria-describedby={corpusHintId}
                      onChange={(e) => { setCorpus(e.target.value as (typeof CORPUS_SETS)[number]); setCorpusError(null); }}>
                      {CORPUS_SETS.map((id) => <option key={id} value={id}>{t(`speech.corpusSets.${id}`)}</option>)}
                    </select>
                  </label>
                  <div id={corpusHintId} className="space-y-1 text-[var(--color-muted)]">
                    {corpusSet === "ru_hard" && <p>{t("speech.corpusHint")}</p>}
                    {corpusSet === "ru_prosody" && <p>{t("speech.corpusProsodyHint")}</p>}
                    {corpusSet === "zh_acting" && <>
                      <p>{t("speech.corpusMandarinHint")}</p>
                      <p>{t("speech.corpusMandarinAsrHint", {
                        settings: t("prefs.title"), models: t("prefs.sections.models"), asr: t("settings.roleAsr"),
                      })}</p>
                    </>}
                    {corpus !== "ru_drama_ipa" && <p>{t("speech.corpusCheckHint")}</p>}
                  </div>
                  {corpusSet === "zh_acting" && (
                    <div className="space-y-1">
                      <label className="flex items-start gap-2 font-medium">
                        <input type="checkbox" checked={holdout} disabled={busy || corpusBusy} aria-describedby={holdoutHintId}
                          onChange={(e) => { setCorpus(e.target.checked ? "zh_acting_holdout" : "zh_acting"); setCorpusError(null); }}
                          className="mt-0.5 h-4 w-4 shrink-0 accent-[var(--color-accent)]" />
                        {t("speech.corpusMandarinHoldout")}
                      </label>
                      <p id={holdoutHintId} className="text-[var(--color-muted)]">{t("speech.corpusMandarinHoldoutHint")}</p>
                    </div>
                  )}
                  {corpus === "ru_drama_ipa" ?
                    <DramaIpaCorpus busy={busy || corpusBusy} setBusy={setCorpusBusy} onOpen={onOpen} /> :
                  <button type="button" onClick={() => void createCorpus()} disabled={blocked || busy || corpusBusy || batchSaving}
                    aria-describedby={holdout ? holdoutHintId : corpusHintId} className={`${start} max-w-full text-[13px] font-medium`}>
                    {corpusBusy ? <Loader2 size={15} className="mt-0.5 shrink-0 animate-spin" /> : <FlaskConical size={15} className="mt-0.5 shrink-0 text-[var(--color-accent)]" />}
                    {t("speech.corpus")}
                  </button>}
                  {corpusError && <p role="alert" className="text-[var(--color-warn)]">{corpusError}</p>}
                </fieldset>
              </div>
            )}
          </div>
          {imported && <div className="space-y-2 text-[12px]">
            <p role="status">{t("fk017.imported", { n: imported.voices_added.length.toLocaleString(i18n.language) })}</p>
            <p>{t("personalCopy.imported")}</p>
            <button className={start} disabled={busy || corpusBusy || batchSaving} onClick={() => onOpen(imported.project_id)}>{t("fk017.open")}</button>
          </div>}
          {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
          {batch && (
            <>
            <BatchList key={batchNumber} title={t("batch.speechTitle")} saveLabel={Object.keys(batchIssues).length ? t("projectExportGuard.retry") : undefined} items={batch} running={batchRunning} locked={batchSaving} onOpen={onOpen} onSaveAll={saveBatch} onClose={() => { setBatch(null); setBatchSource(null); }}
              savedIds={retryCopy?.saved}
              onRetry={() => void runBatch()} stopping={stopping} onStop={() => { stopBatch.current = true; setStopping(true); }}
              options={
                <label className="inline-flex items-center gap-1.5 text-[12px] text-[var(--color-muted)]">{t("speech.format")}
                  <select value={format} disabled={batchSaving} onChange={(e) => { setFormat(e.target.value as ExportFormat); setBatchIssues({}); setRetryCopy(null); }} className="bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-1.5 py-1 text-[12px] text-[var(--color-text)]">
                    {FORMATS.map((f) => <option key={f} value={f}>{f.toUpperCase()}</option>)}
                  </select>
                </label>
              } />
            {Object.entries(batchIssues).map(([pid, issue]) => <div key={pid} role="alert" className="flex flex-wrap items-center gap-2 text-[12px] text-[var(--color-warn)]">
              <span className="min-w-0 flex-1">{issue.name}: {issue.message}</span>
              <button type="button" disabled={batchSaving} onClick={() => onOpen(pid)} className="text-[var(--color-accent)] underline disabled:opacity-40">{t("batch.open")}</button>
            </div>)}
            </>
          )}
          <input ref={batchFiles} type="file" accept=".txt,.md" multiple hidden onChange={(e) => { const l = e.target.files; if (l?.length) void runBatch(l); e.target.value = ""; }} />
          <input ref={txtFiles} type="file" accept=".txt" multiple hidden onChange={(e) => { const l = e.target.files; if (l?.length) void createFromFiles(l); e.target.value = ""; }} />
          <input ref={subsFile} type="file" accept=".srt,.vtt,.ass,.ssa" hidden onChange={(e) => { const f = e.target.files?.[0]; e.target.value = ""; if (f) void openSubs(f); }} />
          <input ref={packFile} type="file" accept=".speechproj" hidden onChange={(e) => { const f = e.target.files?.[0]; e.target.value = ""; if (f) void openPack(f); }} />
        </section>
        <section aria-labelledby="recent-title" className="space-y-2">
          <div role="tablist" aria-labelledby="recent-title" className="flex items-center gap-1">
            <h2 id="recent-title" className="sr-only">{t("speech.recent")}</h2>
            {(["projects", "renders"] as const).map((id) => (
              <button key={id} ref={id === "projects" ? projectsTab : undefined} role="tab" aria-selected={tab === id} onClick={() => setTab(id)}
                className={`px-2.5 py-1 rounded-md text-[13px] font-semibold ${tab === id ? "bg-[var(--color-surface-2)] text-[var(--color-text)]" : "text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>{id === "projects" ? t("speech.recent") : t("renders.title")}</button>
            ))}
          </div>
          {(showEmptySearch || find.length > 0) && (
            <div className="flex items-center gap-2">
              <input ref={searchInput} value={find} onChange={(e) => e.target.value ? setFind(e.target.value) : clearSearch()}
                placeholder={searchLabel} aria-label={searchLabel}
                className="min-w-0 flex-1 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-3 py-1.5 text-[12px] focus:border-[var(--color-accent)] focus:outline-none" />
              {find && <button type="button" onClick={clearSearch} className="text-[12px] text-[var(--color-accent)] underline">{t("status.clear")}</button>}
            </div>
          )}
          {tab === "renders" && <RenderLibrary find={renderFind} onOpen={onOpen} />}
          {tab === "projects" && <>
          {loadError !== null && (
            <div role="alert" className="text-[12px] text-[var(--color-warn)] break-words">
              <p>{loadError}</p>
              <button onClick={load} className="text-[var(--color-accent)] underline">{t("url.retry")}</button>
            </div>
          )}
          {projects === null && loadError === null && <Loader2 size={16} className="animate-spin text-[var(--color-muted)]" />}
          {loadError === null && shownProjects?.length === 0 && (
            <p role="status" className="text-[13px] text-[var(--color-muted)]">{projects?.length ? t("renders.noneFound") : t("speech.noProjects")}</p>
          )}
          <ul className="space-y-1.5">
            {shownProjects?.map((p) => (
              <li key={p.pid} className="group flex items-center gap-2 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface)] hover:border-[var(--color-accent)] transition-colors">
                <button disabled={batchSaving} onClick={() => onOpen(p.pid)} title={p.name || t("speech.untitled")} className="flex-1 min-w-0 text-left px-3 py-2">
                  <div className="text-[13px] font-medium truncate">{p.name || t("speech.untitled")}</div>
                  <div className="text-[11px] text-[var(--color-muted)]">{when(p.mtime)} · {t("speech.readyOf", { ready: p.ready ?? 0, total: p.blocks ?? 0 })}</div>
                  {p.dictionary_error && <div title={p.dictionary_error} className="text-[11px] text-[var(--color-warn)] break-words">{t("speech.dictionaryBroken")}</div>}
                </button>
                <button disabled={batchSaving} onClick={() => void remove(p)} {...named(t("speech.deleteProject"))} className="p-2 mr-1 rounded-md text-[var(--color-muted)] pointer-fine:opacity-0 pointer-fine:group-hover:opacity-100 focus:opacity-100 hover:text-[var(--color-warn)]"><Trash2 size={14} /></button>
              </li>
            ))}
          </ul>
          </>}
        </section>
        </fieldset>
      </div>
      {removed && <UndoToast key={removed.pid} text={t("undo.deleted", { name: removed.name || t("speech.untitled") })} onUndo={async () => { await speechApi.restore(removed.pid); void load(); }} onClose={() => setRemoved(null)} />}
      {podcast !== null && <PodcastWriter active={podcast} onClose={() => setPodcast(false)} onCreated={(pid) => { setPodcast(false); onOpen(pid); }} />}
      {book && <BookImport preview={book} onClose={() => setBook(null)} onCreated={(pid) => { setBook(null); onOpen(pid); }} />}
    </main>
  );
}
