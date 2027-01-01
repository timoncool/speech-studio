import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Archive, Check, FileAudio, FolderInput, Languages, Loader2, Mic, Package, ScanText, Sparkles, Star, Trash2, X } from "lucide-react";
import VoicePairs from "./VoicePairs";
import CloneWalkthrough from "./CloneWalkthrough";
import VoxTraining from "./VoxTraining";
import VoiceCopies from "./VoiceCopies";
import VoicePreview from "./VoicePreview";
import { stopPreview } from "../../lib/voicePreview";
import { api, ApiError, slot, type Selection, type VoiceEntry } from "../../lib/api";
import { askCloneTerms } from "../../lib/cloudConsent";
import { named } from "../../lib/a11y";
import { overlayOpen, useEscapeLayer } from "../../lib/escape";
import { openSettings } from "../../lib/settingsNav";
import { SETTINGS_CHANGED, VOICES_CHANGED, useChanged } from "../../lib/mcpBridge";
import { errorText, langName, prettyVoice, useVoices, voiceLabel } from "../../lib/voices";
import { applyVoiceFilter, NO_FILTER, type VoiceFacts, type VoiceFilter } from "../../lib/voiceFilter";
import VoiceFilterBar from "./VoiceFilterBar";
import VoiceSavedViews from "./VoiceSavedViews";
import ConfirmDialog from "../ConfirmDialog";
import { followJob } from "../../lib/followJob";
import { useStore } from "../../store";
import VoiceAvatar from "./VoiceAvatar";
import VoiceEditor from "./VoiceEditor";
import VoiceRecorder from "./VoiceRecorder";
import VoiceCatalog from "./VoiceCatalog";
import VoiceDesigner from "./VoiceDesigner";
import VoiceTransfer from "./VoiceTransfer";
import type { TransferDrafts } from "./transferDraft";
import Hint, { Tip } from "../Hint";

const AUDIO_ACCEPT = "audio/*,.wav,.mp3,.flac,.m4a,.ogg";
const chip = "inline-flex items-center px-1.5 py-0.5 rounded text-[10px] uppercase tracking-wide bg-[var(--color-surface)] border border-[var(--color-border)] text-[var(--color-muted)]";
const tool = "inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] text-[var(--color-text)] hover:border-[var(--color-accent)] disabled:opacity-40 transition-colors";

const SOURCES = ["pack", "file", "mic", "russia_voices", "speaker", "transfer"] as const;
const modes = ["library", "sample", "design", "training", "cloud"] as const;
type Mode = typeof modes[number];
type LibraryLayer = "filters" | "tools" | "copies";


/** The voice library: every voice of the studio as a persona card, with search, filters and every way to add voices. */
export default function VoiceLibrary({ onClose, onPick }: { onClose: () => void; onPick?: (name: string) => void }) {
  const { t, i18n } = useTranslation();
  const count = (n: number) => n.toLocaleString(i18n.language);
  const { listing, error: loadError, reload, patch } = useVoices();
  const [filter, setFilter] = useState<VoiceFilter>(NO_FILTER);
  const [filtersOpen, setFiltersOpen] = useState(false);
  const [toolsOpen, setToolsOpen] = useState(false);
  const filterButton = useRef<HTMLButtonElement>(null);
  const toolsButton = useRef<HTMLButtonElement>(null);
  const layerOrder = useRef<LibraryLayer[]>([]);
  function activateLayer(layer: LibraryLayer) {
    layerOrder.current = [layer, ...layerOrder.current.filter(item => item !== layer)];
  }
  const [copyBase, setCopyBase] = useState({ listing, filter, generation: 0 });
  const [refreshing, setRefreshing] = useState(false);
  const [copyWarning, setCopyWarning] = useState<string | null>(null);
  if (copyBase.listing !== listing || copyBase.filter !== filter) {
    if (copyBase.listing !== listing) setRefreshing(false);
    setCopyBase({ listing, filter, generation: copyBase.generation + 1 });
  }
  useChanged(VOICES_CHANGED, () => setRefreshing(true));
  function refreshCopies(warning: string | null = null) {
    setCopyWarning(warning);
    setRefreshing(true);
    reload();
  }
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [focusedBatch, setFocusedBatch] = useState<string | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [recording, setRecording] = useState(false);
  const workspace = useRef<HTMLDivElement>(null);
  const tabs = useRef<HTMLDivElement>(null);
  const training = useRef<{ leave: (action: () => void) => void }>(null);
  const [mode, setMode] = useState<Mode>("library");
  const [visited, setVisited] = useState(new Set<Mode>(["library"]));
  const [locked, setLocked] = useState(false);
  const [sampleDirty, setSampleDirty] = useState(false);
  const [designDirty, setDesignDirty] = useState(false);
  const [pending, setPending] = useState<(() => void) | null>(null);
  const [transferName, setTransfer] = useState<string | null>(null);
  const transferButton = useRef<HTMLButtonElement>(null);
  const [transferDrafts] = useState<TransferDrafts>(() => new Map());
  const transfer = listing?.voices.find(voice => voice.name === transferName);
  function closeTransfer() {
    setTransfer(null);
    if (!overlayOpen()) transferButton.current?.focus({ preventScroll: true });
  }
  if (transferName !== null && !transfer) setTransfer(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [cleanBlocked, setCleanBlocked] = useState<File[] | null>(null);
  const [source, setSource] = useState("");
  const [previewFailures, setPreviewFailures] = useState(0);
  const [sel, setSel] = useState<Selection | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const zipInput = useRef<HTMLInputElement>(null);
  const pushActivity = useStore((s) => s.pushActivity);

  const loadSel = () => { api.capabilities().then((c) => setSel(c.selection ?? {}), (e: unknown) => setError(errorText(e))); };
  useEffect(loadSel, []);
  useChanged(SETTINGS_CHANGED, loadSel);
  const closeCopies = useRef<HTMLButtonElement>(null);
  function navigate(next: Mode) {
    if (locked || mode === next) return;
    stopPreview();
    setSource("");
    setVisited(previous => new Set(previous).add(next));
    setMode(next);
  }
  useLayoutEffect(() => {
    tabs.current?.querySelector<HTMLButtonElement>('[aria-selected="true"]')?.focus();
  }, [mode]);
  useLayoutEffect(() => {
    if (filtersOpen) workspace.current?.querySelector<HTMLInputElement>('#library-filters input[type="search"]')?.focus();
  }, [filtersOpen]);
  function leave(action: () => void) {
    if (locked || pending) return;
    const finish = () => {
      if (training.current) training.current.leave(action);
      else action();
    };
    if (sampleDirty || designDirty) setPending(() => finish);
    else finish();
  }
  useEscapeLayer(() => {
    const active = layerOrder.current.find(layer => {
      if (layer === "filters") return filtersOpen;
      if (layer === "tools") return toolsOpen;
      return closeCopies.current !== null;
    });
    if (mode !== "library") navigate("library");
    else if (cleanBlocked) setCleanBlocked(null);
    else if (active === "tools") {
      setToolsOpen(false);
      toolsButton.current?.focus();
    } else if (active === "filters") {
      setFiltersOpen(false);
      filterButton.current?.focus();
    } else if (closeCopies.current) closeCopies.current.click();
    else leave(onClose);
  }, !editing && !recording && !transfer, true, workspace);
  const cleanOn = (slot(sel ?? undefined, "voice_clean") ?? "1") !== "0";
  const setCleanOn = (on: boolean) => { api.setSelection("voice_clean", on ? "1" : "0").then(setSel, (e: unknown) => setError(errorText(e))); };

  const voices = useMemo(() => listing?.voices ?? [], [listing]);
  const langs = useMemo(() => [...new Set(voices.map((v) => v.card.lang).filter(Boolean))].sort((a, b) => langName(a).localeCompare(langName(b))), [voices]);
  const sources = useMemo(() => [...new Set(voices.map((v) => v.card.source).filter(Boolean))].sort(), [voices]);
  const sourceLabel = (s: string) => (SOURCES.includes(s as (typeof SOURCES)[number]) ? t(`voices.src_${s as (typeof SOURCES)[number]}`) : s);
  const activeFilters = [
    filter.gender !== "all" && t(`voices.gender_${filter.gender}`),
    filter.age !== "all" && t(`voices.age_${filter.age}`),
    filter.lang && langName(filter.lang),
    filter.source && sourceLabel(filter.source),
    filter.minDur > 0 && t("voices.durationMin", { s: count(filter.minDur) }),
    filter.transcript !== "any" && t(`voiceviews.${filter.transcript}`),
    filter.fav && t("voices.favorites"),
  ].filter(Boolean);
  const facts = (v: VoiceEntry): VoiceFacts => ({
    label: voiceLabel(v), gender: v.card.gender, age: v.card.age, lang: v.card.lang, description: v.card.description ?? "",
    hasTranscript: !!v.transcript?.trim(),
    tags: [v.name, ...v.card.tags], source: v.card.source, favorite: v.card.favorite, duration: v.card.duration_s ?? null, born: v.card.birth_year ?? null,
    search: [voiceLabel(v), v.card.description ?? "", v.name, ...v.card.tags, v.card.lang, langName(v.card.lang),
      v.card.gender ? t(`voices.gender_${v.card.gender as "female" | "male"}`) : "", v.card.age ? t(`voices.age_${v.card.age as "adult" | "child"}`) : "",
      v.card.source ? sourceLabel(v.card.source) : "", v.card.birth_year ? String(v.card.birth_year) : ""].filter(Boolean).join(" "),
  });
  // favourites stay on top in every order
  const shown = applyVoiceFilter(voices, facts, filter).sort((a, b) => Number(b.card.favorite) - Number(a.card.favorite));
  const editingVoice = editing ? voices.find((v) => v.name === editing) ?? null : null;
  const names = useMemo(() => new Set(voices.map((v) => v.name)), [voices]);
  const resultKey = JSON.stringify([filter, shown.map(v => [v.name, v.revision, v.audio_revision, v.size])]);
  const [result, setResult] = useState({ key: resultKey, generation: 0 });
  // Invalidate confirmation and playback before committing a different result, even if it later changes back.
  if (result.key !== resultKey) {
    setResult({ key: resultKey, generation: result.generation + 1 });
    setSelected(new Set());
    setConfirmingDelete(false);
    setSource("");
  }
  const filterKey = String(result.generation);
  const current = new Set(shown.filter(v => selected.has(v.name)).map(v => v.name));
  const showBatch = !onPick || toolsOpen || current.size > 0;
  if (focusedBatch !== null && !shown.some(v => v.name === focusedBatch)) setFocusedBatch(null);
  useLayoutEffect(() => {
    const active = document.activeElement;
    if (!showBatch && active instanceof HTMLInputElement && active.type === "checkbox" && active.value === focusedBatch) {
      active.closest("li")?.querySelector<HTMLButtonElement>("[data-voice-pick]")?.focus();
    }
  }, [showBatch, focusedBatch]);
  function changeFilter(next: VoiceFilter) {
    setCopyWarning(null);
    setSelected(new Set());
    setConfirmingDelete(false);
    setSource("");
    setFilter(next);
  }
  function toggle(name: string) {
    setConfirmingDelete(false);
    setSelected(previous => {
      const next = new Set(previous);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  }
  function resetFilters() {
    changeFilter({ ...NO_FILTER, sort: filter.sort });
    workspace.current?.querySelector<HTMLInputElement>('#voices-library input[type="search"]')?.focus();
  }

  const importFiles = async (files: File[], clean: boolean) => {
    if (!(await askCloneTerms())) return;
    setBusy("import");
    setError(null);
    try {
      const r = await api.voiceImport(files, { clean, transcribe: true });
      pushActivity(t("voices.imported", { names: r.names.map(prettyVoice).join(", ") }), "done");
      reload();
      for (const j of r.jobs) {
        if ("job_id" in j) await followJob(j.job_id, clean ? "voice_clean" : "voice_transcript").catch(() => undefined);
        else setError(errorText(new ApiError("job", JSON.stringify(j.error))));
      }
      reload();
    } catch (e) {
      if (e instanceof ApiError && e.code === "clean_missing") setCleanBlocked(files);
      else setError(errorText(e));
    } finally { setBusy(null); }
  };
  const untranscribed = voices.filter((v) => !v.transcript?.trim());
  const transcribeAll = async () => {
    setBusy("transcribeAll");
    setError(null);
    try {
      for (const v of untranscribed) {
        const { job_id } = await api.voiceTranscribe(v.name);
        await followJob(job_id, "voice_transcript").catch(() => undefined);
      }
      reload();
    } catch (e) { setError(errorText(e)); } finally { setBusy(null); }
  };
  const pack = async () => {
    setBusy("pack");
    setError(null);
    try {
      const { job_id } = await api.voicesDownloadPack();
      await followJob(job_id, "voices_pack");
      reload();
    } catch (e) { setError(errorText(e)); } finally { setBusy(null); }
  };
  const exportZip = async () => {
    if (!current.size || busy) return;
    setBusy("export");
    setError(null);
    try {
      const blob = await api.voicesExport([...current]);
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = "voices.zip";
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) { setError(errorText(e)); } finally { setBusy(null); }
  };
  // Delete the checked voices together: the library takes a selection, one confirmation deletes all of it.
  const deleteSelected = async () => {
    if (!confirmingDelete || busy || !current.size) return;
    setBusy("deleteSelected");
    setError(null);
    try {
      const targets = [...current];
      const r = await api.voicesDeleteMany(targets);
      pushActivity(t("voices.deletedMany", { n: count(r.deleted.length) }), "done");
      setSelected(new Set());
      reload();
    } catch (e) { setError(errorText(e)); } finally { setBusy(null); setConfirmingDelete(false); }
  };
  const importZip = async (f: File) => {
    setBusy("zip");
    setError(null);
    try {
      const r = await api.voicesImportZip(f);
      pushActivity(t("voices.zipImported", { added: r.added.length, already: r.already.length }), "done");
      reload();
    } catch (e) { setError(errorText(e)); } finally { setBusy(null); }
  };

  return (
    <div className="fixed inset-0 z-[55] grid place-items-center glass-scrim anim-fade" onClick={event => {
      if (onPick && !transfer && event.target === event.currentTarget) leave(onClose);
    }}>
      <div ref={workspace} role="dialog" aria-modal="true" aria-labelledby="voices-title"
        className={`flex flex-col overflow-hidden bg-[var(--color-surface)] ${onPick ? "w-[min(96vw,1100px)] h-[min(92vh,860px)] rounded-xl glass-panel" : "w-full h-dvh"}`}>
        <header className="flex flex-wrap items-center gap-3 border-b border-[var(--color-border)] px-4 py-3">
          <h2 id="voices-title" className="font-semibold">{onPick ? t("r34library.choose") : t("voices.title")}</h2>
          <div role="tablist" ref={tabs} aria-labelledby="voices-title" className="flex flex-wrap gap-1">
            {modes.map((item, index) => (
              <button key={item} id={`tab-${item}`} type="button" role="tab" aria-selected={mode === item}
                aria-controls={`voices-${item}`} tabIndex={mode === item ? 0 : -1}
                aria-label={item === "training" ? t("voxdata.title") : undefined}
                disabled={locked && mode !== item} onClick={() => navigate(item)}
                onKeyDown={event => {
                  const next = { ArrowRight: index + 1, ArrowLeft: index - 1, Home: 0, End: modes.length - 1 }[event.key];
                  if (next === undefined) return;
                  event.preventDefault();
                  navigate(modes[(next + modes.length) % modes.length]);
                }}
                className={`rounded-lg px-3 py-2 text-sm disabled:opacity-40 ${mode === item ? "bg-[var(--color-accent)] text-[var(--color-on-accent)]" : "text-[var(--color-muted)] hover:bg-[var(--color-surface-2)]"}`}>
                {t(`uxvoices.${item}`)}
              </button>
            ))}
          </div>
          <button disabled={locked} onClick={() => leave(onClose)} {...named(t("a11y.close"))} className="ml-auto p-2 disabled:opacity-40"><X size={16} /></button>
        </header>
        <div hidden={mode !== "library"} id="voices-library" role="tabpanel" aria-labelledby="tab-library"
          className="flex flex-col min-h-0 flex-1 overflow-y-auto">
        <div className="flex flex-wrap items-center gap-2 px-3 py-2.5 border-b border-[var(--color-border)]">
          <div id="library-filters" onFocus={() => { if (filtersOpen) activateLayer("filters"); }}
            className={filtersOpen ? "w-full" : "min-w-40 flex-1 [&_[role=group]]:hidden [&>div>div:last-child]:hidden [&>div>div:first-child]:mb-0"}>
            <VoiceFilterBar filter={filter} onChange={changeFilter} languages={langs} langLabel={langName} sources={sources} sourceLabel={sourceLabel} transcripts locale={i18n.language}
              favorites shown={shown.length} total={voices.length} t={t} />
          </div>
          {!filtersOpen && (
            <>
              <span aria-live="polite" className="mono text-xs text-[var(--color-muted)]">{count(shown.length)}/{count(voices.length)}</span>
              {activeFilters.length > 0 && (
                <span className="min-w-0 max-w-[min(100%,24rem)] text-xs [overflow-wrap:anywhere]">{activeFilters.join(" · ")}</span>
              )}
              {(activeFilters.length > 0 || filter.q) && (
                <button type="button" className={tool} onClick={resetFilters}>{t("voices.resetFilters")}</button>
              )}
            </>
          )}
          <button ref={filterButton} type="button" className={tool} aria-expanded={filtersOpen} aria-controls="library-filters"
            onClick={() => { activateLayer("filters"); setFiltersOpen(!filtersOpen); }}>{t("r34library.filters")}</button>
          <button onClick={() => setRecording(true)} className={tool}><Mic size={13} />{t("voices.record")}</button>
          <button onClick={() => fileInput.current?.click()} disabled={!!busy} className={tool}>{busy === "import" ? <Loader2 size={13} className="animate-spin" /> : <FileAudio size={13} />}{t("voices.importFiles")}</button>
          <button ref={toolsButton} type="button" className={tool} aria-expanded={toolsOpen} aria-controls="library-tools"
            onClick={() => { activateLayer("tools"); setToolsOpen(!toolsOpen); }}>{t("r34library.tools")}</button>
          <div id="library-tools" hidden={!toolsOpen} onFocus={() => activateLayer("tools")}
            className="w-full flex flex-wrap items-center gap-2">
            <VoiceSavedViews key={String(toolsOpen)} filter={filter} onApply={changeFilter} />
            <Tip text={t("hint.voicePack")}><button onClick={pack} disabled={!!busy} className={tool}>{busy === "pack" ? <Loader2 size={13} className="animate-spin" /> : <Package size={13} />}{t("voices.pack")}</button></Tip>
            <Tip text={t("hint.voiceZipIn")}><button onClick={() => zipInput.current?.click()} disabled={!!busy} className={tool}>{busy === "zip" ? <Loader2 size={13} className="animate-spin" /> : <FolderInput size={13} />}{t("voices.importZip")}</button></Tip>
            <Tip text={t("hint.voiceZipOut")}><button onClick={exportZip} disabled={!current.size || !!busy} className={tool}>{busy === "export" ? <Loader2 size={13} className="animate-spin" /> : <Archive size={13} />}{t("voices.exportPicked", { n: count(current.size) })}</button></Tip>
            {untranscribed.length > 0 && (
              <Tip text={t("voices.transcribeAllHint")}><button onClick={transcribeAll} disabled={!!busy} className={tool}>
                {busy === "transcribeAll" ? <Loader2 size={13} className="animate-spin" /> : <ScanText size={13} />}{t("voiceviews.global", { n: count(untranscribed.length) })}
              </button></Tip>
            )}
            <label className="ml-auto inline-flex items-center gap-2 text-[12px] cursor-pointer">
              <input type="checkbox" checked={cleanOn} onChange={(e) => setCleanOn(e.target.checked)} className="w-3.5 h-3.5 accent-[var(--color-accent)]" />
              <Sparkles size={13} className="text-[var(--color-accent)]" />{t("voices.cleanToggle")} <Hint text={t("hint.cleanToggle")} />
            </label>
          </div>
          {current.size > 0 && (
            <button onClick={() => setConfirmingDelete(true)} disabled={!!busy} className={`${tool} text-[var(--color-warn)]`}>
              <Trash2 size={13} />{t("voices.deleteSelected", { n: count(current.size) })}
            </button>
          )}
          <input ref={fileInput} type="file" multiple accept={AUDIO_ACCEPT} className="hidden" onChange={(e) => { const f = [...(e.target.files ?? [])]; e.target.value = ""; if (f.length) importFiles(f, cleanOn); }} />
          <input ref={zipInput} type="file" accept=".zip,application/zip" className="hidden" onChange={(e) => { const f = e.target.files?.[0]; e.target.value = ""; if (f) importZip(f); }} />
        </div>

        {(error || loadError) && <div role="alert" className="mx-5 mt-3 px-3 py-2 rounded-lg border border-[var(--color-warn)]/40 text-[12px] text-[var(--color-warn)] break-words">{error ?? loadError}</div>}
        {listing && listing.broken.length > 0 && (
          <div role="alert" className="mx-5 mt-3 px-3 py-2 rounded-lg border border-[var(--color-warn)]/40 text-[12px] text-[var(--color-warn)] break-words">
            {t("voices.broken")} {listing.broken.map((b) => `${b.name}: ${b.error}`).join("; ")}
          </div>
        )}
        {cleanBlocked && (
          <div role="alert" className="mx-5 mt-3 px-3 py-2.5 rounded-lg border border-[var(--color-accent)]/40 bg-[color-mix(in_oklab,var(--color-accent)_8%,transparent)] text-[12px] space-y-2">
            <div>{t("voices.cleanMissing")}</div>
            <div className="flex flex-wrap gap-2">
              <button onClick={() => { setCleanBlocked(null); openSettings("models"); }} className={tool}>{t("voices.cleanDownload")}</button>
              <button onClick={() => { const f = cleanBlocked; setCleanBlocked(null); importFiles(f, false); }} className={tool}>{t("voices.useWithoutCleaning")}</button>
              <button onClick={() => setCleanBlocked(null)} className={tool}>{t("voices.cancel")}</button>
            </div>
          </div>
        )}

        {copyWarning && <p role="alert" className="px-3 text-xs text-[var(--color-warn)]">{copyWarning}</p>}
        {loadError ? <button className={tool} onClick={reload}>{t("voicecopies.reload")}</button>
          : listing && !refreshing && (
            <div className="contents" onFocusCapture={() => activateLayer("copies")}>
              <VoiceCopies key={`${copyBase.generation}:${filterKey}:${previewFailures}`} shown={shown}
                closeRef={closeCopies} editing={editing} onEdit={setEditing}
                onStart={() => { activateLayer("copies"); setCopyWarning(null); }} onRefresh={refreshCopies} />
            </div>
          )}
        <VoicePairs key={previewFailures} shown={shown} source={source} filterKey={filterKey} onClose={() => setSource("")} />
        <div className="flex-1 min-h-52 overflow-y-auto p-3">
          {listing === null && !loadError && <div className="grid place-items-center py-16"><Loader2 size={20} className="animate-spin text-[var(--color-muted)]" /></div>}
          {listing && voices.length === 0 && (
            <div className="max-w-md mx-auto text-center py-12 space-y-3">
              <p className="text-[14px] font-medium">{t("voices.emptyTitle")}</p>
              <p className="text-[12px] text-[var(--color-muted)] leading-relaxed">{t("voices.emptyHint")}</p>
              <div className="flex flex-wrap justify-center gap-2">
                <button onClick={pack} disabled={!!busy} className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40"><Package size={14} />{t("voices.pack")}</button>
                <button onClick={() => setRecording(true)} className={tool}><Mic size={13} />{t("voices.record")}</button>
              </div>
            </div>
          )}
          {listing && voices.length > 0 && shown.length === 0 && (
            <div role="status" className="text-center py-12 space-y-2">
              <p className="text-[13px] text-[var(--color-muted)]">{t("voices.nothingFound")}</p>
              <button type="button" onClick={resetFilters} className="text-[12px] text-[var(--color-accent)] hover:underline">{t("voices.resetFilters")}</button>
            </div>
          )}
          <ul className="grid gap-2.5 [grid-template-columns:repeat(auto-fill,minmax(min(240px,100%),1fr))]">
            {shown.map((v) => (
              <li key={v.name} data-mcp-row={`voice ${voiceLabel(v)}${v.transcript?.trim() ? "" : " (no reference text)"}`} className={`group relative rounded-xl border p-3 transition-colors ${current.has(v.name) ? "border-[var(--color-accent)] bg-[color-mix(in_oklab,var(--color-accent)_7%,var(--color-surface))]" : "border-[var(--color-border)] bg-[var(--color-surface)] hover:border-[color-mix(in_oklab,var(--color-accent)_45%,var(--color-border))]"}`}>
                <div className="flex items-start gap-2.5">
                  <button onClick={() => setEditing(v.name)} className="rounded-full" {...named(t("voices.edit"))}><VoiceAvatar voice={v} /></button>
                  <div className="min-w-0 flex-1">
                    <button onClick={() => setEditing(v.name)} className="block w-full text-left text-[13px] font-semibold truncate hover:text-[var(--color-accent)]" title={v.name}>{voiceLabel(v)}</button>
                    <div className="mt-1 flex flex-wrap gap-1">
                      {v.card.gender && <span className={chip}>{t(`voices.gender_${v.card.gender}`)}</span>}
                      {v.card.age && <span className={chip}>{t(`voices.age_${v.card.age}`)}</span>}
                      {v.card.lang && <span className={chip}>{v.card.lang}</span>}
                      {typeof v.card.duration_s === "number" && <span className={chip}>{t("voices.seconds", { s: count(Math.round(v.card.duration_s)) })}</span>}
                      {typeof v.card.birth_year === "number" && <span className={chip}>{t("voices.born", { year: v.card.birth_year })}</span>}
                      {v.card.cleaned &&<span className={`${chip} text-[var(--color-accent)]`}>{t("voices.cleanedBadge")}</span>}
                      {v.card.variant_of && <span className={chip}>{t("voices.variantBadge", { variant: v.card.variant, of: prettyVoice(v.card.variant_of) })}</span>}
                    </div>
                    {v.card.description && <p className="mt-1 text-[11px] text-[var(--color-muted)] line-clamp-2" title={v.card.description}>{v.card.description}</p>}
                  </div>
                  {(showBatch || focusedBatch === v.name) && (
                    <input type="checkbox" value={v.name} checked={current.has(v.name)} onChange={() => toggle(v.name)}
                      onFocus={() => setFocusedBatch(v.name)} onBlur={() => setFocusedBatch(null)}
                      aria-label={t("voices.select", { name: voiceLabel(v) })}
                      className="mt-0.5 w-3.5 h-3.5 accent-[var(--color-accent)] opacity-60 group-hover:opacity-100 focus:opacity-100" />
                  )}
                </div>
                {v.card.tags.length > 0 && <div className="mt-2 text-[11px] text-[var(--color-muted)] truncate">#{v.card.tags.join(" #")}</div>}
                <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
                  <VoicePreview key={filterKey} voice={v} onFailure={() => { setSource(""); setPreviewFailures(n => n + 1); }} />
                  <button type="button" disabled={shown.length < 2} className="text-[11px] text-[var(--color-accent)] disabled:opacity-40"
                    onClick={() => { stopPreview(); setSource(v.name); }}>{t("audition.compare")}</button>
                  <span className={`text-[11px] truncate flex-1 min-w-20 ${v.transcript?.trim() ? "text-[var(--color-muted)]" : "text-[var(--color-warn)]"}`} title={v.transcript ?? ""}>
                    {v.transcript?.trim() ? <><Check size={11} className="inline mr-0.5 -mt-0.5" />{t("voices.transcriptReady")}</> : t("voices.transcriptNone")}
                  </span>
                  {toolsOpen && <button type="button" onClick={event => {
                    transferButton.current = event.currentTarget;
                    stopPreview();
                    setSource("");
                    setTransfer(v.name);
                  }} {...named(t("voices.transfer"))}
                    className={tool}><Languages size={14} />{t("voices.transfer")}</button>}
                  <button onClick={() => api.voiceSetCard(v.name, { favorite: !v.card.favorite }).then((r) => patch(r.voice), (e: unknown) => setError(errorText(e)))}
                    aria-pressed={v.card.favorite} {...named(t("voices.favorite"))}
                    className={`p-1 rounded-md ${v.card.favorite ? "text-[var(--color-warn)]" : "text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}><Star size={14} fill={v.card.favorite ? "currentColor" : "none"} /></button>
                  {onPick && <button type="button" data-voice-pick aria-label={`${t("voices.pick")}: ${voiceLabel(v)}`}
                    onClick={() => leave(() => onPick(v.name))} className="w-full px-3 py-2 rounded-md bg-[var(--color-accent)] text-[var(--color-on-accent)] text-xs font-semibold">{t("voices.pick")}</button>}
                </div>
              </li>
            ))}
          </ul>
        </div>
        </div>
        <div hidden={mode !== "sample"} id="voices-sample" role="tabpanel" aria-labelledby="tab-sample" className="flex-1 overflow-y-auto">
          {visited.has("sample") && <CloneWalkthrough active={mode === "sample"} onBusy={setLocked} onDirty={setSampleDirty}
            onSaved={() => { reload(); setMode("library"); }} />}
        </div>
        <div hidden={mode !== "design"} id="voices-design" role="tabpanel" aria-labelledby="tab-design" className="flex-1 overflow-y-auto">
          {visited.has("design") && <VoiceDesigner active={mode === "design"} onBusy={setLocked} onDirty={setDesignDirty}
            onKept={() => {
              reload();
              setMode("library");
              setDesignDirty(false);
              setLocked(false);
              setVisited(previous => { const next = new Set(previous); next.delete("design"); return next; });
            }} />}
        </div>
        {visited.has("training") ? <VoxTraining ref={training} active={mode === "training"} onBusy={setLocked} />
          : <div hidden role="tabpanel" id="voices-training" aria-labelledby="tab-training" />}
        <div hidden={mode !== "cloud"} id="voices-cloud" role="tabpanel" aria-labelledby="tab-cloud" className="flex-1 overflow-y-auto">
          {visited.has("cloud") && <VoiceCatalog have={names} active={mode === "cloud"} onBusy={setLocked} onGot={reload} />}
        </div>
      </div>

      {pending && <ConfirmDialog danger title={t("uxvoices.discard")} message={t("voxdata.unsaved")}
        confirmLabel={t("voxdata.discard")} onCancel={() => setPending(null)}
        onConfirm={() => { setPending(null); pending(); }} />}
      {editingVoice && (
        <div onClick={event => event.stopPropagation()}>
          <VoiceEditor key={editingVoice.name} voice={editingVoice} all={voices} onClose={() => setEditing(null)} onChanged={patch}
            onRenamed={(to) => { setEditing(to); refreshCopies(); }} onDeleted={() => { setEditing(null); refreshCopies(); }} />
        </div>
      )}
      {confirmingDelete && (
        <div onClick={(e) => e.stopPropagation()}>
          <ConfirmDialog title={t("voices.deleteSelectedTitle", { n: count(current.size) })}
            message={t("voices.deleteSelectedMessage", { n: count(current.size) })}
            confirmLabel={t("voices.deleteSelected", { n: count(current.size) })} danger
            onCancel={() => setConfirmingDelete(false)} onConfirm={deleteSelected} />
        </div>
      )}
      {recording && <VoiceRecorder clean={cleanOn} onClose={() => setRecording(false)} onRecorded={() => reload()} />}
      {transfer && <VoiceTransfer drafts={transferDrafts} source={transfer} onClose={closeTransfer} onKept={(name) => { setTransfer(null); reload(); setEditing(name); }} />}
    </div>
  );
}
