import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AlertTriangle, ArrowDown, ArrowUp, BookOpen, CheckCircle2, ChevronDown, Circle, Ear, FileUp, Loader2, Plus, SearchCheck, Trash2, X } from "lucide-react";
import { newEntry, speechApi, type DictEntry, type DictKind, type SpeechProject, type UnknownWord } from "../../lib/speech";
import { ApiError, dictionarySnapshotRev, isObsoleteSnapshot } from "../../lib/api";
import { rejectedBeforeWrite, type ConflictChoice } from "../../lib/saveRecovery";
import VersionConflict from "../VersionConflict";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { deferredSave } from "../../lib/deferredSave";
import { createDictionarySearch, dictionaryPage, dictionaryReviewCounts, PAGE_SIZE } from "../../lib/dictionaryPages";
import { PROJECT_CHANGED, isMine, useChanged } from "../../lib/mcpBridge";
import VoicePicker from "./VoicePicker";
import { LANG_CHOICES } from "./langs";
import { followJob } from "../../lib/followJob";
import Hint, { Tip } from "../Hint";

type Tried = { before: { file: string; text: string }; after: { file: string; text: string } };

/** The first sentence of the project with the rule's word, for trying the rule in context. */
function phraseWith(project: SpeechProject, find: string): string {
  const word = find.trim().toLowerCase();
  if (!word) return "";
  for (const b of project.chapters.flatMap((c) => c.blocks)) {
    const at = b.text.toLowerCase().indexOf(word);
    if (at < 0) continue;
    const start = Math.max(0, ...[".", "!", "?", "\n"].map((m) => b.text.lastIndexOf(m, at) + 1));
    const ends = [".", "!", "?", "\n"].map((m) => b.text.indexOf(m, at)).filter((i) => i >= 0);
    let end = ends.length ? Math.min(...ends) + 1 : b.text.length;
    while (end < b.text.length && "»\"”’)".includes(b.text[end])) end += 1;
    return b.text.slice(start, end).trim();
  }
  return find.trim();
}

/** A rule by ear (ElevenLabs, TTS-Story): the phrase as written and with the rule, in the chosen voice. */
function TryByEar({ pid, project, entry }: { pid: string; project: SpeechProject; entry: DictEntry }) {
  const { t } = useTranslation();
  const [phrase, setPhrase] = useState("");
  const fallback = phraseWith(project, entry.find);
  const effective = phrase.trim() || fallback;
  const [voice, setVoice] = useState<string | null>(entry.voice || null);
  const [busy, setBusy] = useState(false);
  const [tried, setTried] = useState<Tried | null>(null);
  const [error, setError] = useState<string | null>(null);
  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      const { job_id } = await speechApi.tryRule(pid, { phrase: effective, rule: entry, voice });
      setTried((await followJob(job_id, "synth")) as Tried);
    } catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  return (
    <div className="sm:col-span-4 space-y-1.5 rounded-md border border-[var(--color-border)] p-2">
      <div className="flex flex-wrap items-center gap-1.5">
        <Ear size={13} className="text-[var(--color-accent)]" />
        <span className="font-medium text-[var(--color-text)]">{t("dict.tryTitle")}</span>
        <input value={phrase} onChange={(ev) => setPhrase(ev.target.value)} placeholder={fallback || t("dict.tryPhrase")} aria-label={t("dict.tryPhrase")} className={`${field} flex-1 min-w-[12rem]`} />
        <VoicePicker value={voice} onChange={setVoice} inherit={t("dict.tryProjectVoice")} label={t("dict.voice")} className={`${field} w-40`} />
        <button onClick={() => void run()} disabled={busy || !effective} className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-medium disabled:opacity-40">
          {busy && <Loader2 size={12} className="animate-spin" />}{t("dict.tryRun")}
        </button>
      </div>
      {error && <p role="alert" className="text-[var(--color-warn)] break-words">{error}</p>}
      {tried && (["before", "after"] as const).map((k) => (
        <div key={k} className="flex flex-wrap items-center gap-2">
          <span className="w-28 shrink-0">{t(k === "before" ? "dict.tryBefore" : "dict.tryAfter")}</span>
          <audio controls preload="none" src={speechApi.tryUrl(pid, tried[k].file)} className="h-8" />
          <span className="mono break-all text-[var(--color-text)]">{tried[k].text}</span>
        </div>
      ))}
    </div>
  );
}

type Tab = "project" | "global";
const KINDS: DictKind[] = ["word", "regex", "phonemes"];
const field = "bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";

/** Pronunciation dictionary of the project and of the studio: order, kinds, scope, counts, Balabolka import, unknown words. */
type Snapshot = { entries: DictEntry[] };
type DictionaryState = {
  base: Snapshot | null;
  draft: DictEntry[] | null;
  remote: Snapshot | null;
  conflict: "merge" | "unknownWrite" | null;
  error: string | null;
  loading: boolean;
  saving: boolean;
  importing: boolean;
  generation: number;
};

function unfinished(entries: DictEntry[]) {
  return entries.some(entry => !entry.find.trim());
}

function useDictionary(pid: string | null, saved: () => void) {
  const [state, publish] = useState<DictionaryState>({
    base: null, draft: null, remote: null, conflict: null, error: null,
    loading: true, saving: false, importing: false, generation: 0,
  });
  const current = useRef(state);
  const [writer] = useState(() => deferredSave(600));
  const active = useRef(false);
  const onSaved = useRef(saved);
  useEffect(() => { onSaved.current = saved; }, [saved]);

  // Event handlers and flush see the same snapshot even before React commits the next render.
  const update = useCallback((change: Partial<DictionaryState>) => {
    current.current = { ...current.current, ...change };
    publish(current.current);
  }, []);

  const read = useCallback(async (kind?: DictionaryState["conflict"]) => {
    const before = current.current;
    const generation = before.generation + 1;
    const dirty = before.importing || (before.draft !== null && before.draft !== before.base?.entries);
    const conflict = dirty ? kind || before.conflict || "merge" : null;
    writer.cancel();
    update({ generation, conflict, remote: null, loading: true, error: conflict ? before.error : null,
      ...(!conflict && { base: null, draft: null }) });
    // A notice during PUT must be reconciled against a read made after that PUT settles.
    if (before.saving) return;
    try {
      const snapshot = await (pid === null ? speechApi.dictionary() : speechApi.projectDictionary(pid));
      if (!active.current || current.current.generation !== generation) return;
      if (isObsoleteSnapshot(snapshot) || dictionarySnapshotRev(snapshot) === undefined)
        throw new ApiError("invalid_revision", "");
      update(conflict ? { remote: snapshot, loading: false, error: before.loading ? before.error : null }
        : { base: snapshot, draft: snapshot.entries, loading: false });
    } catch (problem) {
      if (active.current && current.current.generation === generation)
        update({ loading: false, error: errorText(problem) });
    }
  }, [pid, update, writer]);

  useEffect(() => {
    active.current = true;
    void read();
    return () => {
      active.current = false;
      writer.cancel();
    };
  }, [read, writer]);

  async function write(base: Snapshot, draft: DictEntry[]) {
    const generation = current.current.generation;
    update({ saving: true });
    try {
      const revision = dictionarySnapshotRev(base);
      if (isObsoleteSnapshot(base)) throw new ApiError("invalid_revision", "");
      let response: Snapshot;
      if (pid === null && typeof revision === "string") response = await speechApi.saveDictionary(draft, revision);
      else if (pid !== null && typeof revision === "number") response = await speechApi.saveProjectDictionary(pid, draft, revision);
      else throw new ApiError("invalid_revision", "");
      if (!active.current) return;
      if (isObsoleteSnapshot(response) || dictionarySnapshotRev(response) === undefined)
        throw new ApiError("invalid_revision", "");
      if (current.current.generation === generation) {
        update({ base: response, draft: current.current.draft === draft ? response.entries : current.current.draft,
          conflict: null, remote: null, error: null });
      }
      onSaved.current();
    } catch (problem) {
      if (!active.current) return;
      if (current.current.generation === generation) {
        const changed = problem instanceof ApiError && ["project_changed", "dictionary_changed", "invalid_revision"].includes(problem.code);
        if (problem instanceof ApiError && problem.code === "dict-invalid") {
          if (current.current.draft === draft) writer.cancel();
          update({ base, conflict: null, remote: null });
        } else if (changed || current.current.conflict || !rejectedBeforeWrite(problem)) {
          update({ conflict: changed || rejectedBeforeWrite(problem) ? "merge" : "unknownWrite", loading: true });
          writer.cancel();
        }
        update({ error: errorText(problem) });
      }
      throw problem;
    } finally {
      if (active.current) {
        update({ saving: false });
        if (current.current.loading) void read();
      }
    }
  }

  function edit(change: (list: DictEntry[]) => DictEntry[]) {
    const { draft, conflict } = current.current;
    if (!active.current || !draft || (conflict && !current.current.importing)) return;
    const next = change([...draft]);
    update({ draft: next });
    if (conflict) return;
    if (unfinished(next)) return writer.cancel();
    writer.schedule(async () => {
      const { base, draft, conflict } = current.current;
      if (active.current && base && draft === next && !conflict) await write(base, next);
    });
  }

  async function resolve(choice: ConflictChoice) {
    const now = current.current;
    if (!active.current || now !== state || now.loading || now.saving || now.importing || !now.conflict) return;
    if (choice === "retry") return read();
    if (!now.remote || !now.draft || isObsoleteSnapshot(now.remote)) return read();
    if (choice === "local") {
      if (!unfinished(now.draft)) return write(now.remote, now.draft);
      update({ base: now.remote, remote: null, conflict: null, error: null });
      return;
    }
    update({ base: now.remote, draft: now.remote.entries, remote: null, conflict: null, error: null });
  }

  const incomplete = useMemo(() => state.draft !== null && state.draft !== state.base?.entries && unfinished(state.draft),
    [state.draft, state.base]);
  return { ...state, incomplete, read, edit, resolve, flush: writer.flush,
    importingNow: (importing: boolean) => update({ importing }),
    clean: () => {
      const now = current.current;
      return active.current && !now.conflict && !now.saving && (!now.draft || now.draft === now.base?.entries);
    },
  };
}

type DictionaryProps = { pid: string; project: SpeechProject; onSaved: () => void; onClose: () => void };

export default function DictionaryDialog(props: DictionaryProps) {
  return <DictionaryEditor key={props.pid} {...props} />;
}

function DictionaryEditor({ pid, project, onSaved, onClose }: DictionaryProps) {
  const { t, i18n } = useTranslation();
  const [requested, setPage] = useState(1);
  const scroller = useRef<HTMLDivElement>(null);
  const [tab, setTab] = useState<Tab>("project");
  const [countResult, setCountResult] = useState<{
    request: symbol; counts: Record<string, number> | null; error: string | null;
  } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [locked, setLocked] = useState(false);
  const importing = useRef<Promise<boolean> | null>(null);
  const [importError, setImportError] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const [reviewShown, setReviewShown] = useState<"all" | "none" | "approved" | "fix">("all");
  const [open, setOpen] = useState<string | null>(null);
  const [unknown, setUnknown] = useState<UnknownWord[] | null>(null);
  const [looking, setLooking] = useState(false);
  const file = useRef<HTMLInputElement>(null);
  const closing = useRef(false);
  const [countsEpoch, setCountsEpoch] = useState(0);
  const refresh = () => setCountsEpoch(n => n + 1);
  const local = useDictionary(pid, () => { refresh(); onSaved(); });
  const studio = useDictionary(null, refresh);
  const projectEntries = local.draft;
  const global = studio.draft;
  const selected = tab === "project" ? local : studio;
  const conflict = local.conflict ? local : studio.conflict ? studio : null;
  const saving = local.saving || studio.saving || local.importing || studio.importing;
  // The server counts both saved dictionaries against the entire project, independent of the view.
  const canCount = !saving && !conflict && !local.loading && !studio.loading;
  const countRequest = useMemo(() =>
    canCount && projectEntries === local.base?.entries && global === studio.base?.entries
      ? Symbol(String(countsEpoch)) : null,
    [canCount, projectEntries, global, local.base, studio.base, countsEpoch]);
  const counts = countResult?.request === countRequest ? countResult.counts : null;
  const countError = countResult?.request === countRequest ? countResult.error : null;
  useChanged(PROJECT_CHANGED, (notice) => {
    if (isMine(notice)) return;
    if (notice.changed === "everything" || notice.pid === pid) void local.read();
    if (notice.changed === "everything" || notice.changed === "dictionary") void studio.read();
  });
  useEffect(() => {
    if (!countRequest) return;
    let active = true;
    const timer = window.setTimeout(async () => {
      try {
        const { counts } = await speechApi.dictionaryCounts(pid);
        if (active) setCountResult({ request: countRequest, counts, error: null });
      } catch (problem) {
        if (active) setCountResult({ request: countRequest, counts: null, error: errorText(problem) });
      }
    }, 400);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [pid, countRequest]);
  const close = async () => {
    if (closing.current || conflict) return;
    closing.current = true;
    setLocked(true);
    const imported = !importing.current || await importing.current;
    const results = await Promise.allSettled([local.flush(), studio.flush()]);
    if (imported && results.every(result => result.status === "fulfilled") && local.clean() && studio.clean()) {
      onClose();
      return;
    }
    closing.current = false;
    setLocked(false);
  };
  useEscapeLayer(() => void close(), !conflict);
  const ready = selected.draft !== null && !locked && !conflict;
  const entries = selected.draft;
  const setEntries = (f: (list: DictEntry[]) => DictEntry[], target: Tab = tab) => {
    if (!closing.current && !conflict) (target === "project" ? local : studio).edit(f);
  };
  const patch = (id: string, change: Partial<DictEntry>) => setEntries((list) => list.map((e) => (e.id === id ? { ...e, ...change } : e)));
  const move = (id: string, dir: -1 | 1) => setEntries((list) => {
    const i = list.findIndex((e) => e.id === id);
    const j = i + dir;
    if (i < 0 || j < 0 || j >= list.length) return list;
    [list[i], list[j]] = [list[j], list[i]];
    setPage(Math.floor(j / PAGE_SIZE) + 1);
    return list;
  });
  const add = (find = "", say = "", target: Tab = tab) => {
    const e = newEntry(find, say);
    setTab(target);
    setEntries((list) => [e, ...list], target);
    setOpen(e.id);
    setFilter("");
    setReviewShown("all");
    setPage(1);
    if (scroller.current) scroller.current.scrollTop = 0;
  };
  const [search] = useState(createDictionarySearch);
  const shown = useMemo(() => entries ? search(entries, filter, reviewShown) : [], [entries, filter, reviewShown, search]);
  const reviewCounts = useMemo(() => entries ? dictionaryReviewCounts(entries) : null, [entries]);
  const { page, pages, offset, rows } = dictionaryPage(shown, requested);
  if (entries && requested !== page) setPage(page);
  const filtered = !!filter.trim() || reviewShown !== "all";
  useEffect(() => {
    if (scroller.current) scroller.current.scrollTop = 0;
  }, [page, tab, filter, reviewShown]);

  const importFile = (f: File) => {
    if (!ready || importing.current || closing.current) return;
    setImportError(null);
    selected.importingNow(true);
    importing.current = speechApi.importDictionary(f).then(result => {
      selected.edit(list => [...list, ...result.entries]);
      return true;
    }).catch(problem => {
      setImportError(errorText(problem));
      return false;
    }).finally(() => {
      selected.importingNow(false);
      importing.current = null;
    });
  };
  const findUnknown = async () => {
    setLooking(true);
    setError(null);
    try { setUnknown((await speechApi.unknownWords(pid)).words); } catch (e) { setError(errorText(e)); } finally { setLooking(false); }
  };

  const tabBtn = (id: Tab, label: string, n: number) => (
    <button role="tab" aria-selected={tab === id} onClick={() => { setTab(id); setPage(1); }}
      className={`px-3 py-1.5 rounded-md text-[12px] font-medium border transition-colors ${tab === id ? "border-[var(--color-accent)] bg-[color-mix(in_oklab,var(--color-accent)_14%,transparent)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
      {label} <span className="tabnum text-[var(--color-muted)]">{n}</span>
    </button>
  );
  return (
    <>
    <div inert={locked || !!conflict} className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={() => void close()}>
      <div role="dialog" aria-modal="true" aria-labelledby="dict-title" className="w-[min(96vw,1000px)] h-[min(90vh,760px)] flex flex-col rounded-xl glass-panel anim-pop" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-center gap-3 px-5 pt-4 pb-3 border-b border-[var(--color-border)]">
          <BookOpen size={16} className="text-[var(--color-accent)]" />
          <h2 id="dict-title" className="font-semibold">{t("dict.title")}</h2>
          <div role="tablist" className="flex gap-1.5">
            {tabBtn("project", t("dict.project"), projectEntries?.length ?? 0)}
            {tabBtn("global", t("dict.global"), global?.length ?? 0)}
          </div>
          {saving && <Loader2 size={13} className="animate-spin text-[var(--color-muted)]" />}
          <button onClick={() => void close()} {...named(t("a11y.close"))} className="ml-auto text-[var(--color-muted)] hover:text-[var(--color-text)]"><X size={16} /></button>
        </div>
        <div className="flex flex-wrap items-center gap-2 px-5 py-2.5">
          <button onClick={() => add()} disabled={!ready} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-medium disabled:opacity-40"><Plus size={13} />{t("dict.add")}</button>
          <Tip text={t("dict.importHint")}><button onClick={() => file.current?.click()} disabled={!ready || local.importing || studio.importing} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40"><FileUp size={13} />{t("dict.import")}</button></Tip>
          <input ref={file} type="file" accept=".dic,.rex,.bxd" hidden onChange={(e) => { const f = e.target.files?.[0]; e.target.value = ""; if (f) void importFile(f); }} />
          <Tip text={t("dict.unknownHint")}><button onClick={() => void findUnknown()} disabled={looking} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40" title={t("dict.unknownHint")}>
            {looking ? <Loader2 size={13} className="animate-spin" /> : <SearchCheck size={13} />}{t("dict.unknown")}
          </button></Tip>
          <select value={reviewShown} onChange={(e) => { setReviewShown(e.target.value as typeof reviewShown); setPage(1); }} aria-label={t("dict.reviewShow")} className={`${field} ml-auto w-40`}>
            {entries && (["all", "none", "approved", "fix"] as const).map((r) => <option key={r} value={r}>{t(`dict.reviewShow_${r}`, { n: reviewCounts![r] })}</option>)}
          </select>
          <input value={filter} onChange={(e) => { setFilter(e.target.value); setPage(1); }} placeholder={t("dict.search")} aria-label={t("dict.search")} className={`${field} w-48`} />
        </div>
        {(local.incomplete || studio.incomplete) && (
          <div role="status" className="mx-5 mb-2 text-[12px] text-[var(--color-warn)] break-words">
            {local.incomplete && <p>{t("dict.project")}: {t("uxdictdraft.incomplete")}</p>}
            {studio.incomplete && <p>{t("dict.global")}: {t("uxdictdraft.incomplete")}</p>}
          </div>
        )}
        {pages > 1 && (
          <nav aria-label={t("dict.pages")} className="flex flex-wrap items-center justify-center gap-2 px-5 pb-2 text-[12px]">
            <button className={field} disabled={page === 1} onClick={() => setPage(1)}>{t("dict.firstPage")}</button>
            <button className={field} disabled={page === 1} onClick={() => setPage(page - 1)}>{t("dict.previousPage")}</button>
            <span role="status" className="tabnum">{t("dict.pageStatus", {
              page: page.toLocaleString(i18n?.language), pages: pages.toLocaleString(i18n?.language),
              total: shown.length.toLocaleString(i18n?.language),
            })}</span>
            <button className={field} disabled={page === pages} onClick={() => setPage(page + 1)}>{t("dict.nextPage")}</button>
            <button className={field} disabled={page === pages} onClick={() => setPage(pages)}>{t("dict.lastPage")}</button>
          </nav>
        )}
        {(error || importError || local.error || studio.error || countError) && (
          <div role="alert" className="mx-5 mb-2 px-3 py-2 rounded-lg border border-[var(--color-warn)]/40 text-[12px] text-[var(--color-warn)] break-words">
            {error && <p>{error}</p>}
            {importError && <p>{importError}</p>}
            {countError && <p>{t("dict.count")}: {countError} <button onClick={refresh}>{t("speech.conflictRetry")}</button></p>}
            {local.error && <p>{t("dict.project")}: {local.error}</p>}
            {studio.error && <p>{t("dict.global")}: {studio.error}</p>}
            {!entries && selected.error && <button onClick={() => void selected.read()}>{t("speech.conflictRetry")}</button>}
          </div>
        )}
        <div className="flex-1 min-h-0 flex">
          <div ref={scroller} className="flex-1 min-w-0 overflow-y-auto px-5 pb-4">
            <p className="text-[11px] text-[var(--color-muted)] mb-2">{t(tab === "project" ? "dict.projectHint" : "dict.globalHint")}</p>
            {selected.loading && <p className="py-10 text-center text-[13px] text-[var(--color-muted)]"><Loader2 size={14} className="animate-spin inline mr-1" />{t("dict.loading")}</p>}
            {ready && !shown.length && <p className="py-10 text-center text-[13px] text-[var(--color-muted)]">{filtered ? t("dict.nothingFound") : t("dict.empty")}</p>}
            <ol start={offset + 1} className="space-y-1">
              {rows.map((e, i) => {
                const n = counts ? counts[e.id] ?? 0 : null;
                const expanded = open === e.id;
                return (
                  <li key={e.id} className={`rounded-lg border ${e.enabled ? "border-[var(--color-border)]" : "border-dashed border-[var(--color-border)] opacity-60"}`}>
                    <div className="flex items-center gap-1.5 px-2 py-1.5">
                      <input type="checkbox" checked={e.enabled} onChange={(ev) => patch(e.id, { enabled: ev.target.checked })} {...named(t("dict.enabled"))} className="w-4 h-4 accent-[var(--color-accent)]" />
                      <select value={e.kind} onChange={(ev) => patch(e.id, { kind: ev.target.value as DictKind })} aria-label={t("dict.kind")} className={`${field} w-28`}>
                        {KINDS.map((k) => <option key={k} value={k}>{t(`dict.kind_${k}`)}</option>)}
                      </select>
                      <input value={e.find} onChange={(ev) => patch(e.id, { find: ev.target.value })} placeholder={t("dict.find")} aria-label={t("dict.find")} aria-required="true" aria-invalid={!e.find.trim()} className={`${field} flex-1 min-w-0 mono`} />
                      <span className="text-[var(--color-muted)]">→</span>
                      <input value={e.say} onChange={(ev) => patch(e.id, { say: ev.target.value })} placeholder={t(e.kind === "phonemes" ? "dict.sayPhonemes" : "dict.say")} aria-label={t("dict.say")} className={`${field} flex-1 min-w-0 mono`} />
                      <span title={t("dict.count")} className={`w-9 text-right tabnum text-[11px] ${n ? "text-[var(--color-accent)]" : "text-[var(--color-muted)]"}`}>{n?.toLocaleString(i18n?.language)}</span>
                      <button onClick={() => patch(e.id, { review: e.review === "approved" ? "fix" : e.review === "fix" ? "" : "approved" })}
                        className={`p-1 rounded ${e.review === "approved" ? "text-[var(--color-accent)]" : e.review === "fix" ? "text-[var(--color-warn)]" : "text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}
                        {...named(t(`dict.review_${e.review || "none"}`))}>{e.review === "approved" ? <CheckCircle2 size={13} /> : e.review === "fix" ? <AlertTriangle size={13} /> : <Circle size={13} />}</button>
                      <button onClick={() => move(e.id, -1)} disabled={offset + i === 0 || filtered} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("dict.up"))}><ArrowUp size={12} /></button>
                      <button onClick={() => move(e.id, 1)} disabled={offset + i === shown.length - 1 || filtered} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("dict.down"))}><ArrowDown size={12} /></button>
                      <button onClick={() => setOpen(expanded ? null : e.id)} aria-expanded={expanded} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("dict.more"))}><ChevronDown size={13} className={expanded ? "rotate-180" : ""} /></button>
                      <button onClick={() => setEntries((list) => list.filter((x) => x.id !== e.id))} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-warn)]" {...named(t("dict.remove"))}><Trash2 size={12} /></button>
                    </div>
                    {expanded && (
                      <div className="grid gap-2 sm:grid-cols-4 px-2 pb-2 text-[11px] text-[var(--color-muted)]">
                        <label className="flex items-center gap-1.5"><input type="checkbox" checked={e.case_sensitive} onChange={(ev) => patch(e.id, { case_sensitive: ev.target.checked })} className="accent-[var(--color-accent)]" />{t("dict.caseSensitive")}</label>
                        <label className="flex items-center gap-1.5"><input type="checkbox" checked={e.whole_word} disabled={e.kind === "regex"} onChange={(ev) => patch(e.id, { whole_word: ev.target.checked })} className="accent-[var(--color-accent)]" />{t("dict.wholeWord")}</label>
                        <label>{t("dict.lang")} <Hint text={t("hint.dictLang")} />
                          <select value={e.lang} onChange={(ev) => patch(e.id, { lang: ev.target.value })} className={`${field} mt-1 w-full`}>
                            <option value="">{t("dict.any")}</option>
                            {LANG_CHOICES.filter((l) => l !== "auto").map((l) => <option key={l} value={l}>{l.toUpperCase()}</option>)}
                          </select>
                        </label>
                        <label>{t("dict.voice")} <Hint text={t("hint.dictVoice")} />
                          <VoicePicker value={e.voice || null} onChange={(v) => patch(e.id, { voice: v ?? "" })} inherit={t("dict.any")} label={t("dict.voice")} className={`${field} mt-1 w-full`} />
                        </label>
                        <TryByEar pid={pid} project={project} entry={e} />
                        <label className="sm:col-span-4">{t("dict.note")}
                          <input value={e.note} onChange={(ev) => patch(e.id, { note: ev.target.value })} className={`${field} mt-1 w-full`} />
                        </label>
                        <p className="sm:col-span-4">{t(`dict.kindHint_${e.kind}`)}{e.source !== "manual" ? ` · ${t("dict.from", { source: e.source })}` : ""}</p>
                      </div>
                    )}
                  </li>
                );
              })}
            </ol>
          </div>
          {unknown && (
            <aside aria-label={t("dict.unknown")} className="w-64 shrink-0 border-l border-[var(--color-border)] overflow-y-auto px-3 py-2">
              <div className="flex items-center justify-between mb-1.5">
                <h3 className="text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)]">{t("dict.unknown")}</h3>
                <button onClick={() => setUnknown(null)} className="text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={13} /></button>
              </div>
              {!unknown.length && <p className="text-[12px] text-[var(--color-muted)]">{t("dict.unknownNone")}</p>}
              <ul className="space-y-0.5">
                {unknown.map((w) => (
                  <li key={w.word} className="group flex items-center gap-1.5 text-[12px]">
                    <span className="flex-1 min-w-0 truncate" title={t(`dict.why_${w.why}`)}>{w.word}</span>
                    <span className="tabnum text-[10px] text-[var(--color-muted)]">{w.count}</span>
                    <button onClick={() => add(w.word, w.word, "project")} disabled={projectEntries === null} className="p-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-accent)] disabled:opacity-40" {...named(t("dict.addWord", { word: w.word }))}><Plus size={12} /></button>
                  </li>
                ))}
              </ul>
            </aside>
          )}
        </div>
      </div>
    </div>
    {conflict?.conflict && <>
      <div role="alert" className="fixed top-2 left-1/2 -translate-x-1/2 z-[90] glass-panel rounded-md p-2 break-words">
        {t(conflict === local ? "dict.project" : "dict.global")} {conflict.error}
      </div>
      <VersionConflict key={`${conflict === local}:${conflict.generation}`}
        conflict={{ kind: conflict.conflict, busy: conflict.loading || conflict.saving || conflict.importing,
          canKeepLocal: !!conflict.remote, canUseServer: !!conflict.remote }}
        onResolve={conflict.resolve} />
    </>}
    </>
  );
}
