import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AlertTriangle, ArrowDown, ArrowUp, BookOpen, CheckCircle2, ChevronDown, ChevronLeft, ChevronRight, Circle, Ear, FileUp, Loader2, Plus, SearchCheck, Trash2, X } from "lucide-react";
import { newEntry, speechApi, type DictEntry, type DictKind, type SpeechProject, type UnknownWord } from "../../lib/speech";
import { ApiError, acceptDictionaryRevision, resetDictionaryRevisions } from "../../lib/api";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { deferredSave } from "../../lib/deferredSave";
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
type DictionaryConflict =
  | { scope: "project"; entries: DictEntry[]; rev: number }
  | { scope: "global"; entries: DictEntry[]; token?: string };
const KINDS: DictKind[] = ["word", "regex", "phonemes"];
const PAGE_SIZE = 80;
const field = "bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";

/** Pronunciation dictionary of the project and of the studio: order, kinds, scope, counts, Balabolka import, unknown words. */
export default function DictionaryDialog({ pid, project, onSaved, onClose }: {
  pid: string;
  project: SpeechProject;
  /** Проект сохранён на сервере после правки словаря: окно перечитывает ключи блоков. */
  onSaved: () => void;
  onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const [tab, setTab] = useState<Tab>("project");
  const [global, setGlobal] = useState<DictEntry[] | null>(null);
  const [counts, setCounts] = useState<Record<string, number>>({});
  // The per-rule counts are a separate read: a failure must name its cause instead of leaving the counts at zero.
  const [countsError, setCountsError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [conflict, setConflict] = useState<DictionaryConflict | null>(null);
  const [saving, setSaving] = useState(false);
  const [filter, setFilter] = useState("");
  const [page, setPage] = useState(0);
  const scroll = useRef<HTMLDivElement>(null);
  const [reviewShown, setReviewShown] = useState<"all" | "none" | "approved" | "fix">("all");
  const [open, setOpen] = useState<string | null>(null);
  const [unknown, setUnknown] = useState<UnknownWord[] | null>(null);
  const [looking, setLooking] = useState(false);
  const file = useRef<HTMLInputElement>(null);
  const dirtyGlobal = useRef(false);
  // The global list's content token: the latest save names it, so a save made over a list someone else changed is refused
  // and the accepted list read again, as the project tab does with its revision.
  const globalToken = useRef<string | undefined>(undefined);
  const globalAttempt = useRef(0);
  const globalLoad = useRef(0);
  const saveAttempt = useRef(0);
  const conflictRequest = useRef(0);
  // Отложенное сохранение: правка запускает ожидание заново, а закрытие окна сохраняет то, что ждёт, вместо того
  // чтобы бросить последнюю правку вместе с таймером.
  const projectSave = useRef(deferredSave(600));
  const globalSave = useRef(deferredSave(600));
  const latestSaved = useRef(onSaved);
  useEffect(() => { latestSaved.current = onSaved; }, [onSaved]);
  // Перевод нужен и ответу, пришедшему после смены языка: он берётся отсюда, чтобы сам запрос списка не зависел от
  // личности переводчика и не перечитывался, заменяя несохранённую правку.
  const translate = useRef(t);
  useEffect(() => { translate.current = t; }, [t]);
  // словарь проекта приходит отдельным запросом: он бывает в сотню тысяч записей и не едет вместе с проектом
  const [projectEntries, setProjectEntries] = useState<DictEntry[] | null>(null);
  const dirtyProject = useRef(false);
  const closing = useRef(false);
  // Каждый запрос списка получает номер: ответ, пришедший после более нового запроса (чужая правка при загрузке),
  // устарел и список не подменяет.
  const listRequest = useRef(0);
  const globalRequest = useRef(0);
  // Сохранение меняет встреченность правил: счётчики надо перечитать, хотя список окна тот же.
  const [countsEpoch, setCountsEpoch] = useState(0);
  const countsRequest = useRef(0);
  // Текущие списки окон: успех сохранения чистит пометку «не сохранено» только у того снимка, который сохранили.
  const projectEntriesNow = useRef<DictEntry[] | null>(null);
  const globalNow = useRef<DictEntry[] | null>(null);

  const readConflict = useCallback(async (scope: "project" | "global") => {
    const request = ++conflictRequest.current;
    try {
      if (scope === "project") {
        const remote = await speechApi.projectDictionary(pid);
        if (request === conflictRequest.current && dirtyProject.current && remote.rev !== undefined) setConflict({ scope, entries: remote.entries, rev: remote.rev });
      } else {
        const remote = await speechApi.dictionaryWithRev();
        if (request === conflictRequest.current && dirtyGlobal.current) setConflict({ scope, entries: remote.entries, token: remote.token });
      }
    } catch (e) {
      if (request === conflictRequest.current) setError(errorText(e));
    }
  }, [pid]);

  const resolveConflict = useCallback((overwrite: boolean) => {
    if (!conflict) return;
    conflictRequest.current += 1;
    setError(null);
    setConflict(null);
    if (conflict.scope === "project") {
      if (!acceptDictionaryRevision(pid, conflict.rev)) {
        setError(t("dict.changedElsewhere"));
        void readConflict("project");
        return;
      }
      saveAttempt.current += 1;
      projectSave.current.cancel();
      if (!overwrite) {
        dirtyProject.current = false;
        projectEntriesNow.current = conflict.entries;
        setProjectEntries(conflict.entries);
        return;
      }
      const draft = projectEntriesNow.current?.map((entry) => ({ ...entry })) ?? [];
      dirtyProject.current = true;
      projectEntriesNow.current = draft;
      setProjectEntries(draft);
      return;
    }
    globalAttempt.current += 1;
    globalLoad.current += 1;
    globalSave.current.cancel();
    globalToken.current = conflict.token;
    if (!overwrite) {
      dirtyGlobal.current = false;
      globalNow.current = conflict.entries;
      setGlobal(conflict.entries);
      return;
    }
    const draft = globalNow.current?.map((entry) => ({ ...entry })) ?? [];
    dirtyGlobal.current = true;
    globalNow.current = draft;
    setGlobal(draft);
  }, [conflict, pid, readConflict, t]);
  useEffect(() => { projectEntriesNow.current = projectEntries; }, [projectEntries]);
  useEffect(() => { globalNow.current = global; }, [global]);
  // Номер попытки сохранения: 409 устаревшей попытки не должен отменять правки, сделанные после перечитывания.
  // Импорт словаря ещё идёт: закрытие окна ждёт его, иначе добавленные записи не успеют попасть в сохранение. Импортов
  // может быть несколько сразу — ждём все.
  const importing = useRef(new Set<Promise<void>>());

  const loadProjectDictionary = useCallback(() => {
    const request = ++listRequest.current;
    const read = async (attempt: number): Promise<void> => {
      const { entries, rev } = await speechApi.projectDictionary(pid);
      if (request !== listRequest.current) return;
      // the list and the revision it was read at are accepted together: an answer older than the installed list is stale
      if (rev !== undefined && !acceptDictionaryRevision(pid, rev)) {
        if (attempt < 2) { await read(attempt + 1); return; }
        setError(translate.current("dict.changedElsewhere"));
        return;
      }
      setProjectEntries(entries);
    };
    read(0).catch((e: unknown) => { if (request === listRequest.current) setError(errorText(e)); });
  }, [pid]);

  // The global list is accepted with the content token its answer named, so a save from it cannot replace rules another
  // window or an agent changed meanwhile: that save is refused and the accepted list is read again.
  const loadGlobal = useCallback(() => {
    const load = ++globalLoad.current;
    const request = ++globalRequest.current;
    const read = async (): Promise<void> => {
      const { entries, token } = await speechApi.dictionaryWithRev();
      if (request !== globalRequest.current || load !== globalLoad.current) return;
      globalToken.current = token;
      globalNow.current = entries;
      setGlobal(entries);
    };
    read().catch((e: unknown) => { if (request === globalRequest.current) setError(errorText(e)); });
  }, []);

  useEffect(() => { loadGlobal(); }, [loadGlobal]);
  useEffect(() => { loadProjectDictionary(); }, [loadProjectDictionary]);
  const reloadGlobal = useCallback(() => {
    globalAttempt.current += 1;
    globalSave.current.cancel();
    dirtyGlobal.current = false;
    // the live reference is dropped with the state, as for the project list: an import that answers meanwhile waits for
    // the accepted list instead of appending to the one it replaces
    globalNow.current = null;
    setGlobal(null);
    loadGlobal();
  }, [loadGlobal]);
  // Чужое сохранение: список окна устарел, а PUT словаря заменяет его целиком. Перед перечитыванием отменяем
  // отложенную запись, иначе она вернула бы устаревший список поверх чужой правки; и до ответа список закрыт, чтобы
  // правка, начатая под старый список, не попала в PUT.
  const reloadProject = useCallback(() => {
    saveAttempt.current += 1;
    projectSave.current.cancel();
    dirtyProject.current = false;
    // the live reference is dropped with the state, not after the next render: an import that answers before the render
    // must see that the list is being replaced, not append to the one it replaces
    projectEntriesNow.current = null;
    setProjectEntries(null);
    loadProjectDictionary();
  }, [loadProjectDictionary]);
  useChanged(PROJECT_CHANGED, (notice) => {
    // the studio restarted: its revisions begin again, so nothing accepted before names the new sequence; a global list
    // accepted from the old service is read again for the same reason
    if ((notice as { changed?: string }).changed === "everything") {
      resetDictionaryRevisions();
      if (dirtyProject.current) { setError(t("dict.changedElsewhere")); void readConflict("project"); }
      else reloadProject();
      if (dirtyGlobal.current) { setError(t("dict.changedElsewhere")); void readConflict("global"); }
      else reloadGlobal();
      return;
    }
    if (notice.pid !== pid || notice.deleted || isMine(notice)) return;
    if (dirtyProject.current) { setError(t("dict.changedElsewhere")); void readConflict("project"); }
    else reloadProject();
  });
  useEffect(() => {
    if (!dirtyProject.current || !projectEntries) return;
    const saved = projectEntries;
    const attempt = ++saveAttempt.current;
    projectSave.current.schedule(async () => {
      setSaving(true);
      try {
        await speechApi.saveProjectDictionary(pid, saved);
        // only the snapshot that was saved is clean: an edit made while the PUT ran is still unsaved, so a foreign save
        // before its debounce must still be reported instead of silently cancelling it
        if (projectEntriesNow.current === saved) {
          dirtyProject.current = false;
          setError(null);
        }
        setCountsEpoch((n) => n + 1);
        latestSaved.current();
      } catch (e) {
        // a save a newer attempt has already superseded cannot reload over it: its 409 is about the state that attempt
        // replaced
        if (attempt === saveAttempt.current) {
          setError(errorText(e));
          if (e instanceof ApiError && e.code === "project_changed") {
            if (dirtyProject.current) void readConflict("project");
            else reloadProject();
          }
        }
        throw e;
      } finally { setSaving(false); }
    });
  }, [pid, projectEntries, reloadProject, readConflict]);
  useEffect(() => {
    const request = ++countsRequest.current;
    const timer = window.setTimeout(() => {
      speechApi.dictionaryCounts(pid).then(
        (r) => { if (request === countsRequest.current) { setCounts(r.counts); setCountsError(null); } },
        (e: unknown) => { if (request === countsRequest.current) setCountsError(errorText(e)); },
      );
    }, 400);
    return () => { window.clearTimeout(timer); countsRequest.current += 1; };
  }, [pid, projectEntries, global, countsEpoch]);
  useEffect(() => {
    if (!global || !dirtyGlobal.current) return;
    const saved = global;
    const attempt = ++globalAttempt.current;
    const load = globalLoad.current;
    globalSave.current.schedule(async () => {
      setSaving(true);
      try {
        // A queued write uses the token issued by the preceding write, not the token current when it was queued.
        const token = globalToken.current;
        const answer = await speechApi.saveDictionary(saved, token);
        if (load === globalLoad.current) globalToken.current = answer.token ?? token;
        if (globalNow.current === saved) {
          dirtyGlobal.current = false;
          setError(null);
        }
        setCountsEpoch((n) => n + 1);
      } catch (e) {
        // a save a newer attempt superseded cannot reload over it: its conflict is about the list that attempt replaced
        if (attempt === globalAttempt.current) {
          setError(errorText(e));
          if (e instanceof ApiError && e.code === "project_changed") {
            if (dirtyGlobal.current) void readConflict("global");
            else reloadGlobal();
          }
        }
        throw e;
      } finally { setSaving(false); }
    });
  }, [global, reloadGlobal, readConflict]);
  useEffect(() => () => {
    void projectSave.current.flush().catch(() => undefined);
    void globalSave.current.flush().catch(() => undefined);
  }, []);
  // Закрытие сохраняет ожидающее и дожидается идущего сохранения; ошибка остаётся видимой в открытом окне.
  const close = async () => {
    if (closing.current) return;
    closing.current = true;
    try {
      // an import can be started between the awaits of closing: every phase is rechecked until nothing is left
      for (;;) {
        while (importing.current.size) {
          // the imported entries reach the save only after the import answers: wait for them and for the save it schedules
          await Promise.all([...importing.current]);
          await new Promise<void>((resolve) => { window.setTimeout(resolve, 0); });
        }
        await projectSave.current.flush();
        await globalSave.current.flush();
        if (!importing.current.size) break;
      }
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally { closing.current = false; }
  };
  useEscapeLayer(() => void close());
  const ready = tab === "project" ? projectEntries !== null : global !== null;


  const entries = useMemo(() => (tab === "project" ? projectEntries ?? [] : global ?? []), [tab, projectEntries, global]);
  const setEntries = (f: (list: DictEntry[]) => DictEntry[], target: Tab = tab) => {
    // the window is closing and its savers may already have flushed: a rule edit now could be lost with the unmount
    if (closing.current) return;
    if (target === "project") { dirtyProject.current = true; setProjectEntries((list) => f([...(list ?? [])])); }
    else { dirtyGlobal.current = true; setGlobal((g) => f([...(g ?? [])])); }
  };
  const patch = (id: string, change: Partial<DictEntry>) => setEntries((list) => list.map((e) => (e.id === id ? { ...e, ...change } : e)));
  const move = (id: string, dir: -1 | 1) => setEntries((list) => {
    const i = list.findIndex((e) => e.id === id);
    const j = i + dir;
    if (i < 0 || j < 0 || j >= list.length) return list;
    [list[i], list[j]] = [list[j], list[i]];
    return list;
  });
  const add = (find = "", say = "", target: Tab = tab) => {
    const e = newEntry(find, say);
    setTab(target);
    setEntries((list) => [e, ...list], target);
    setOpen(e.id);
    setFilter("");
    goToPage(0);
  };
  const shown = useMemo(() => {
    const q = filter.trim().toLowerCase();
    const byText = q ? entries.filter((e) => e.find.toLowerCase().includes(q) || e.say.toLowerCase().includes(q)) : entries;
    return reviewShown === "all" ? byText : byText.filter((e) => (e.review || "none") === reviewShown);
  }, [entries, filter, reviewShown]);
  const reviewCounts = useMemo(() => {
    const totals = { all: entries.length, none: 0, approved: 0, fix: 0 };
    for (const entry of entries) totals[entry.review || "none"] += 1;
    return totals;
  }, [entries]);
  const pageCount = Math.max(1, Math.ceil(shown.length / PAGE_SIZE));
  const currentPage = Math.min(page, pageCount - 1);
  const start = currentPage * PAGE_SIZE;
  const pageEntries = shown.slice(start, start + PAGE_SIZE);
  const number = new Intl.NumberFormat(i18n?.resolvedLanguage);

  function goToPage(next: number) {
    setPage(next);
    if (scroll.current) scroll.current.scrollTop = 0;
  }

  const importFile = async (f: File) => {
    // once closing began the window may unmount before a new import could be saved: its rules would be lost
    if (closing.current) { setError(t("dict.changedElsewhere")); return; }
    setError(null);
    // the tab the import was started on is where its rules belong, whatever tab is shown when it answers
    const target = tab;
    const task = (async () => {
      try {
        const r = await speechApi.importDictionary(f);
        // a foreign change may have started a reload: add to the list the reload accepts, never to an empty stand-in
        const current = () => (target === "project" ? projectEntriesNow.current : globalNow.current);
        for (let waited = 0; current() === null && waited < 600; waited += 1) {
          await new Promise<void>((resolve) => { window.setTimeout(resolve, 50); });
        }
        const list = current();
        if (list === null) {
          // the error stays visible; the imported entries were never added, so the file can be imported again
          setError(t("dict.changedElsewhere"));
          return;
        }
        // the current list is updated at once, so a second import that answers before the next render keeps both files' rules
        const next = [...list, ...r.entries];
        if (target === "project") {
          projectEntriesNow.current = next;
          setProjectEntries(next);
          dirtyProject.current = true;
        } else {
          globalNow.current = next;
          setGlobal(next);
          dirtyGlobal.current = true;
        }
      } catch (e) { setError(errorText(e)); }
    })();
    importing.current.add(task);
    try { await task; } finally { importing.current.delete(task); }
  };
  const findUnknown = async () => {
    setLooking(true);
    setError(null);
    try { setUnknown((await speechApi.unknownWords(pid)).words); } catch (e) { setError(errorText(e)); } finally { setLooking(false); }
  };

  const tabBtn = (id: Tab, label: string, n: number) => (
    <button role="tab" aria-selected={tab === id} onClick={() => { setTab(id); goToPage(0); }}
      className={`px-3 py-1.5 rounded-md text-[12px] font-medium border transition-colors ${tab === id ? "border-[var(--color-accent)] bg-[color-mix(in_oklab,var(--color-accent)_14%,transparent)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
      {label} <span className="tabnum text-[var(--color-muted)]">{number.format(n)}</span>
    </button>
  );
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={() => void close()}>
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
          <Tip text={t("dict.importHint")}><button onClick={() => file.current?.click()} disabled={!ready} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40"><FileUp size={13} />{t("dict.import")}</button></Tip>
          <input ref={file} type="file" accept=".dic,.rex,.bxd" hidden onChange={(e) => { const f = e.target.files?.[0]; e.target.value = ""; if (f) void importFile(f); }} />
          <Tip text={t("dict.unknownHint")}><button onClick={() => void findUnknown()} disabled={looking} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40" title={t("dict.unknownHint")}>
            {looking ? <Loader2 size={13} className="animate-spin" /> : <SearchCheck size={13} />}{t("dict.unknown")}
          </button></Tip>
          <select value={reviewShown} onChange={(e) => { setReviewShown(e.target.value as typeof reviewShown); goToPage(0); }} aria-label={t("dict.reviewShow")} className={`${field} ml-auto w-40`}>
            {(["all", "none", "approved", "fix"] as const).map((r) => <option key={r} value={r}>{t(`dict.reviewShow_${r}`, { n: number.format(reviewCounts[r]) })}</option>)}
          </select>
          <input value={filter} onChange={(e) => { setFilter(e.target.value); goToPage(0); }} placeholder={t("dict.search")} aria-label={t("dict.search")} className={`${field} w-48`} />
        </div>
        {pageCount > 1 && <div className="flex items-center justify-end gap-2 px-5 pb-2 text-[12px]">
          <button type="button" {...named(t("dict.previousPage"))} disabled={currentPage === 0}
            onClick={() => goToPage(currentPage - 1)} className={`${field} disabled:opacity-40`}><ChevronLeft size={14} /></button>
          <span className="tabnum" aria-live="polite">{t("dict.pageRange", {
            from: number.format(start + 1), to: number.format(start + pageEntries.length), total: number.format(shown.length),
          })}</span>
          <button type="button" {...named(t("dict.nextPage"))} disabled={currentPage === pageCount - 1}
            onClick={() => goToPage(currentPage + 1)} className={`${field} disabled:opacity-40`}><ChevronRight size={14} /></button>
        </div>}
        {error && <p role="alert" className="mx-5 mb-2 px-3 py-2 rounded-lg border border-[var(--color-warn)]/40 text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
        {conflict && <div className="mx-5 mb-2 flex flex-wrap items-center gap-2 text-[12px]">
          <button type="button" onClick={() => resolveConflict(false)} className={field}>{t("dict.useServerVersion")}</button>
          <button type="button" onClick={() => resolveConflict(true)} className={field}>{t("dict.overwriteWithDraft")}</button>
        </div>}
        {countsError && <p role="alert" className="mx-5 mb-2 text-[11px] text-[var(--color-warn)] break-words">{t("dict.countsFailed", { cause: countsError })}</p>}
        <div className="flex-1 min-h-0 flex">
          <div ref={scroll} className="flex-1 min-w-0 overflow-y-auto px-5 pb-4">
            <p className="text-[11px] text-[var(--color-muted)] mb-2">{t(tab === "project" ? "dict.projectHint" : "dict.globalHint")}</p>
            {((tab === "project" && projectEntries === null) || (tab === "global" && global === null)) && <p className="py-10 text-center text-[13px] text-[var(--color-muted)]"><Loader2 size={14} className="animate-spin inline mr-1" />{t("dict.loading")}</p>}
            {ready && !shown.length && <p className="py-10 text-center text-[13px] text-[var(--color-muted)]">{filter ? t("dict.nothingFound") : t("dict.empty")}</p>}
            <ol className="space-y-1">
              {pageEntries.map((e, offset) => {
                const i = start + offset;
                const n = counts[e.id] ?? 0;
                const expanded = open === e.id;
                return (
                  <li key={e.id} className={`rounded-lg border ${e.enabled ? "border-[var(--color-border)]" : "border-dashed border-[var(--color-border)] opacity-60"}`}>
                    <div className="flex items-center gap-1.5 px-2 py-1.5">
                      <input type="checkbox" checked={e.enabled} onChange={(ev) => patch(e.id, { enabled: ev.target.checked })} {...named(t("dict.enabled"))} className="w-4 h-4 accent-[var(--color-accent)]" />
                      <select value={e.kind} onChange={(ev) => patch(e.id, { kind: ev.target.value as DictKind })} aria-label={t("dict.kind")} className={`${field} w-28`}>
                        {KINDS.map((k) => <option key={k} value={k}>{t(`dict.kind_${k}`)}</option>)}
                      </select>
                      <input value={e.find} onChange={(ev) => patch(e.id, { find: ev.target.value })} placeholder={t("dict.find")} aria-label={t("dict.find")} className={`${field} flex-1 min-w-0 mono`} />
                      <span className="text-[var(--color-muted)]">→</span>
                      <input value={e.say} onChange={(ev) => patch(e.id, { say: ev.target.value })} placeholder={t(e.kind === "phonemes" ? "dict.sayPhonemes" : "dict.say")} aria-label={t("dict.say")} className={`${field} flex-1 min-w-0 mono`} />
                      <span title={t("dict.count")} className={`w-9 text-right tabnum text-[11px] ${n ? "text-[var(--color-accent)]" : "text-[var(--color-muted)]"}`}>{n}</span>
                      <button onClick={() => patch(e.id, { review: e.review === "approved" ? "fix" : e.review === "fix" ? "" : "approved" })}
                        className={`p-1 rounded ${e.review === "approved" ? "text-[var(--color-accent)]" : e.review === "fix" ? "text-[var(--color-warn)]" : "text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}
                        {...named(t(`dict.review_${e.review || "none"}`))}>{e.review === "approved" ? <CheckCircle2 size={13} /> : e.review === "fix" ? <AlertTriangle size={13} /> : <Circle size={13} />}</button>
                      <button onClick={() => move(e.id, -1)} disabled={i === 0 || !!filter} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("dict.up"))}><ArrowUp size={12} /></button>
                      <button onClick={() => move(e.id, 1)} disabled={i === shown.length - 1 || !!filter} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("dict.down"))}><ArrowDown size={12} /></button>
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
  );
}
