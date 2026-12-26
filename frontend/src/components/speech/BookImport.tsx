import { useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { BookOpen, ChevronDown, Loader2, X } from "lucide-react";
import { speechApi, type BookPreview, type RebuildStats } from "../../lib/speech";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import VoicePicker from "./VoicePicker";
import { Tip } from "../Hint";


/** The structure of a book before synthesis: which chapters to voice, their titles and text, the voice; then a project.
 * With `into` the book is an edited source of that project: the counts of what stays voiced come first, then the
 * project is rebuilt. */
export default function BookImport({ preview, into, onClose, onCreated }: { preview: BookPreview; into?: string; onClose: () => void; onCreated: (pid: string) => void }) {
  const { t } = useTranslation();
  const active = useRef<{ id: string; controller: AbortController } | null>(null);
  const [canceling, setCanceling] = useState(false);
  const [cancelled, setCancelled] = useState(false);
  useEscapeLayer(() => { if (!busy) onClose(); });
  const duration = (secs: number) => {
    const m = Math.max(1, Math.round(secs / 60));
    return m < 60 ? t("book.minutes", { m }) : t("book.hours", { h: Math.floor(m / 60), m: m % 60 });
  };
  const [picked, setPicked] = useState<Record<number, boolean>>(() => Object.fromEntries(preview.chapters.map((c) => [c.index, !c.skip])));
  const [titles, setTitles] = useState<Record<number, string>>(() => Object.fromEntries(preview.chapters.map((c) => [c.index, c.title])));
  const [texts, setTexts] = useState<Record<number, string>>({});
  const [originalTexts, setOriginalTexts] = useState<Record<number, string>>({});
  const [open, setOpen] = useState<number | null>(null);
  const [name, setName] = useState(preview.title);
  const [voice, setVoice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [names, setNames] = useState<Set<string>>(() => new Set(preview.names.map((n) => n.name)));
  const [namesToDict, setNamesToDict] = useState(true);
  const [dialogue, setDialogue] = useState(false);
  const [counted, setCounted] = useState<RebuildStats | null>(null);
  const chosen = preview.chapters.filter((c) => picked[c.index]);
  const total = useMemo(() => chosen.reduce((s, c) => s + c.est_secs, 0), [chosen]);
  const edit = async (index: number) => {
    if (open === index) { setOpen(null); return; }
    setOpen(index);
    if (texts[index] === undefined) {
      try { const c = await speechApi.bookChapter(preview.id, index); setOriginalTexts((x) => ({ ...x, [index]: c.text })); setTexts((x) => ({ ...x, [index]: c.text })); } catch (e) { setError(errorText(e)); }
    }
  };
  const create = async (apply = true) => {
    if (active.current) return;
    const requestId = crypto.randomUUID();
    const controller = new AbortController();
    active.current = { id: requestId, controller };
    setBusy(true);
    setCanceling(false);
    setError(null);
    setCancelled(false);
    try {
      const r = await speechApi.fromBook({
        into, dry_run: into ? !apply : undefined,
        id: preview.id, name: name.trim() || undefined, voice,
        chapters: chosen.map((c) => ({ index: c.index,
          ...(titles[c.index] !== c.title ? { title: titles[c.index] } : {}),
          ...(originalTexts[c.index] !== undefined && texts[c.index] !== originalTexts[c.index] ? { text: texts[c.index] } : {}),
        })),
        names: namesToDict ? preview.names.map((n) => n.name).filter((n) => names.has(n)) : [],
        dialogue,
      }, requestId, controller.signal);
      if (into && !apply) { setCounted(r.stats ?? null); return; }
      onCreated(r.project_id);
    } catch (e) { if (!controller.signal.aborted) setError(errorText(e)); } finally { if (active.current?.id === requestId) { active.current = null; setBusy(false); setCanceling(false); } }
  };
  const cancel = async () => {
    const request = active.current;
    if (!request || canceling) return;
    setCanceling(true);
    try {
      const result = await speechApi.cancelBookImport(request.id);
      if (!result.cancelled) throw new Error(t("bookProgress.cancelNotAccepted"));
      if (active.current?.id !== request.id) return;
      request.controller.abort();
      setCancelled(true);
      setCanceling(false);
      setBusy(false);
      active.current = null;
    } catch (e) { if (active.current?.id === request.id) { setError(errorText(e)); setCanceling(false); } }
  };
  const field = "bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";
  const controlsLocked = busy || !!(into && counted);
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={() => { if (!busy) onClose(); }}>
      <div role="dialog" aria-modal="true" aria-labelledby="book-title" className="w-[min(96vw,860px)] h-[min(90vh,780px)] flex flex-col rounded-xl glass-panel anim-pop" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-center gap-3 px-5 pt-4 pb-3 border-b border-[var(--color-border)]">
          <BookOpen size={16} className="text-[var(--color-accent)]" />
          <h2 id="book-title" className="font-semibold">{t("book.title")}</h2>
          <span className="text-[12px] text-[var(--color-muted)] truncate">{[preview.author, preview.lang.toUpperCase()].filter(Boolean).join(" · ")}</span>
          {(preview.removed.notes > 0 || preview.removed.links > 0) && <span className="text-[11px] text-[var(--color-muted)]">{t("book.removed", { notes: preview.removed.notes, links: preview.removed.links })}</span>}
          <button onClick={onClose} disabled={busy} {...named(t("a11y.close"))} className="ml-auto text-[var(--color-muted)] hover:text-[var(--color-text)]"><X size={16} /></button>
        </div>
        <fieldset disabled={controlsLocked} className="contents">
        <div className="flex flex-wrap items-center gap-2 px-5 py-2.5">
          <input value={name} onChange={(e) => setName(e.target.value)} aria-label={t("speech.name")} className={`${field} flex-1 min-w-48 text-[13px]`} />
          <VoicePicker value={voice} onChange={setVoice} label={t("speech.voice")} />
          <button onClick={() => setPicked(Object.fromEntries(preview.chapters.map((c) => [c.index, true])))} className="px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] hover:border-[var(--color-accent)]">{t("book.all")}</button>
          <button onClick={() => setPicked(Object.fromEntries(preview.chapters.map((c) => [c.index, !c.skip])))} className="px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] hover:border-[var(--color-accent)]">{t("book.suggested")}</button>
        </div>
        <ol className="flex-1 min-h-0 overflow-y-auto px-5 pb-3 space-y-1">
          {preview.chapters.map((c) => (
            <li key={c.index} className={`rounded-lg border ${picked[c.index] ? "border-[var(--color-border)]" : "border-dashed border-[var(--color-border)] opacity-60"}`}>
              <div className="flex items-center gap-2 px-2 py-1.5">
                <input type="checkbox" checked={!!picked[c.index]} onChange={(e) => setPicked((p) => ({ ...p, [c.index]: e.target.checked }))} {...named(t("book.voiceIt"))} className="w-4 h-4 accent-[var(--color-accent)]" />
                <input value={titles[c.index] ?? ""} onChange={(e) => setTitles((x) => ({ ...x, [c.index]: e.target.value }))} placeholder={t("book.untitled")} aria-label={t("book.chapterTitle")} className={`${field} flex-1 min-w-0`} />
                {c.skip && <Tip text={t("book.skipHint")}><span className="text-[10px] text-[var(--color-warn)]">{t(`book.skip_${c.skip}`)}</span></Tip>}
                <span className="w-24 text-right text-[11px] tabnum text-[var(--color-muted)]">{duration(c.est_secs)}</span>
                <button onClick={() => void edit(c.index)} aria-expanded={open === c.index} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("book.editText"))}><ChevronDown size={13} className={open === c.index ? "rotate-180" : ""} /></button>
              </div>
              {open === c.index ? (
                texts[c.index] === undefined ? <Loader2 size={13} className="m-2 animate-spin text-[var(--color-muted)]" /> : (
                  <textarea value={texts[c.index]} onChange={(e) => setTexts((x) => ({ ...x, [c.index]: e.target.value }))} rows={10} aria-label={t("book.chapterText")}
                    className={`${field} mx-2 mb-2 w-[calc(100%-1rem)] resize-y leading-relaxed text-[12px]`} />
                )
              ) : (
                <p className="px-9 pb-1.5 text-[11px] text-[var(--color-muted)] line-clamp-2">{c.head}</p>
              )}
            </li>
          ))}
        </ol>
        {preview.names.length > 0 && (
          <div className="px-5 py-2 border-t border-[var(--color-border)] space-y-1.5">
            <label className="flex items-center gap-2 text-[12px] cursor-pointer">
              <input type="checkbox" checked={namesToDict} onChange={(e) => setNamesToDict(e.target.checked)} className="w-3.5 h-3.5 accent-[var(--color-accent)]" />
              {t("book.namesToDict", { n: names.size })}
            </label>
            {namesToDict && (
              <div className="flex flex-wrap gap-1 max-h-20 overflow-y-auto">
                {preview.names.map((n) => {
                  const on = names.has(n.name);
                  return (
                    <button key={n.name} type="button" aria-pressed={on} onClick={() => setNames((s) => { const x = new Set(s); if (on) x.delete(n.name); else x.add(n.name); return x; })}
                      className={`px-2 py-0.5 rounded-md border text-[11px] ${on ? "border-[var(--color-accent)] text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-muted)] line-through"}`}>{n.name} <span className="tabnum text-[var(--color-muted)]">{n.count}</span></button>
                  );
                })}
              </div>
            )}
          </div>
        )}
        <label className="flex items-start gap-2 px-5 py-2 border-t border-[var(--color-border)] text-[12px] cursor-pointer">
          <input type="checkbox" checked={dialogue} onChange={(e) => setDialogue(e.target.checked)} className="mt-0.5 w-3.5 h-3.5 accent-[var(--color-accent)]" />
          <span>{t("book.dialogue")}<span className="block text-[11px] text-[var(--color-muted)]">{t("book.dialogueHint")}</span></span>
        </label>
        </fieldset>
        <div className="flex flex-wrap items-center gap-3 px-5 py-3 border-t border-[var(--color-border)]">
          <span className="text-[12px] text-[var(--color-muted)]">{t("book.summary", { n: chosen.length, of: preview.chapters.length, time: duration(total) })}</span>
          {error && <span role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</span>}
          {busy && <span role="status" className="inline-flex items-center gap-2 text-[12px] text-[var(--color-muted)]"><Loader2 size={14} className="animate-spin" />{canceling ? t("bookProgress.canceling") : t("bookProgress.processing")}</span>}
          {cancelled && <span role="status" className="text-[12px] text-[var(--color-muted)]">{t("bookProgress.cancelled")}</span>}
          {busy && <button onClick={() => void cancel()} disabled={canceling} className="px-3 py-2 rounded-lg border border-[var(--color-border)] text-[13px] disabled:opacity-50">{t("bookProgress.cancel")}</button>}
          {into && counted ? (
            <>
              <span role="status" className="basis-full text-[12px]">{t("book.rebuildCounts", counted)}</span>
              <button onClick={() => setCounted(null)} disabled={busy} className="ml-auto px-3 py-2 rounded-lg border border-[var(--color-border)] text-[13px] hover:border-[var(--color-accent)]">{t("book.rebuildBack")}</button>
              <button onClick={() => void create(true)} disabled={busy} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
                {busy && <Loader2 size={14} className="animate-spin" />}{t("book.rebuildApply")}
              </button>
            </>
          ) : (
            <button onClick={() => void create(!into)} disabled={busy || !chosen.length} className="ml-auto inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
              {busy && <Loader2 size={14} className="animate-spin" />}{into ? t("book.rebuild") : t("book.create")}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
