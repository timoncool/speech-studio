import { useId, useRef, useState } from "react";
import FieldDictation from "../FieldDictation";
import { textareaText } from "../../lib/textareaSource";
import { useTranslation } from "react-i18next";
import { BookOpen, ChevronDown, Loader2, X } from "lucide-react";
import { speechApi, type BookPreview, type BookRemoval, type RebuildStats } from "../../lib/speech";
import { ApiError } from "../../lib/api";
import { useBookOperation } from "../../lib/bookOperation";
import { blockOptions, readBlockLimit, saveBlockLimit, type BlockLimitSource, type FileBlockLimit } from "../../lib/fileBlockLimit";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import VoicePicker from "./VoicePicker";
import BookRemovals from "./BookRemovals";
import { renderRemovals } from "../../lib/bookRemovals";
import { Tip } from "../Hint";


export function FileBlockField({ source, limit, onChange }: {
  source: BlockLimitSource; limit: FileBlockLimit; onChange: (limit: FileBlockLimit) => void;
}) {
  const { t, i18n } = useTranslation();
  const hint = useId();
  const options = blockOptions(limit);
  return (
    <div className="space-y-1 text-[12px]">
      <div className="flex flex-wrap items-center gap-2">
        <label className="flex items-center gap-2">
          <input type="checkbox" checked={limit.enabled} aria-describedby={hint}
            onChange={(e) => onChange(saveBlockLimit(source, { ...limit, enabled: e.target.checked }))} />
          {t("speech.blockTargetCustom")}
        </label>
        {limit.enabled && <input inputMode="numeric" value={limit.value} aria-label={t("speech.blockTargetChars")}
          aria-invalid={!options} aria-describedby={hint}
          className="w-32 rounded-md border border-[var(--color-border)] aria-invalid:border-[var(--color-warn)] bg-[var(--color-surface-2)] px-2 py-1"
          onChange={(e) => onChange(saveBlockLimit(source, { ...limit, value: e.target.value }))} />}
      </div>
      <div id={hint} className="text-[11px] text-[var(--color-muted)]">
        {options ? t("speech.blockTargetHint", { n: (options.block_chars ?? 400).toLocaleString(i18n.language) })
          : <span role="alert" className="text-[var(--color-warn)]">{t("speech.blockTargetInvalid", { max: Number.MAX_SAFE_INTEGER.toLocaleString(i18n.language) })}</span>}
        {limit.storageError && <p role="alert">{t("speech.blockTargetStorage")}</p>}
      </div>
    </div>
  );
}

type BookImportProps = {
  preview: BookPreview;
  into?: string;
  beforeSubmit?: () => Promise<void>;
  onClose: () => void;
  onCreated: (pid: string) => void;
};

/** The structure of a book before synthesis: which chapters to voice, their titles and text, the voice; then a project.
 * With `into` the book is an edited source of that project: the counts of what stays voiced come first, then the
 * project is rebuilt. */
export default function BookImport(props: BookImportProps) {
  return <BookForm key={`${props.preview.id}:${props.into}`} {...props} />;
}

function BookForm({ preview, into, beforeSubmit, onClose, onCreated }: BookImportProps) {
  const { t } = useTranslation();
  const { run, cancel, discard, phase, kind, error } = useBookOperation();
  const close = () => {
    discard();
    onClose();
  };
  useEscapeLayer(close);
  const duration = (secs: number) => {
    const m = Math.max(1, Math.round(secs / 60));
    return m < 60 ? t("book.minutes", { m }) : t("book.hours", { h: Math.floor(m / 60), m: m % 60 });
  };
  const [draft, setDraft] = useState(() => ({
    picked: Object.fromEntries(preview.chapters.map((c) => [c.index, !c.skip])),
    titles: Object.fromEntries(preview.chapters.map((c) => [c.index, c.title])),
    texts: {} as Record<number, string>,
    removals: {} as Record<number, { clean: string; items: BookRemoval[]; selected: string[] }>,
    name: preview.title,
    voice: null as string | null,
    names: new Set(preview.names.map((n) => n.name)),
    namesToDict: true,
    dialogue: false,
    limit: readBlockLimit("book"),
  }));
  const options = blockOptions(draft.limit);
  const { picked, titles, texts, removals, name, voice, names, namesToDict, dialogue } = draft;
  const change = (patch: Partial<typeof draft>) => setDraft((previous) => ({ ...previous, ...patch }));
  const [open, setOpen] = useState<number | null>(null);
  const chapterArea = useRef<HTMLTextAreaElement>(null);
  const editText = (index: number, text: string) => setDraft(previous => ({
    ...previous, texts: { ...previous.texts, [index]: text },
  }));
  const [details, setDetails] = useState<number | null>(null);
  const [count, setCount] = useState<{ draft: typeof draft; stats: RebuildStats } | null>(null);
  const counted = count?.draft === draft ? count.stats : null;
  const [created, setCreated] = useState(false);
  const busy = phase !== null && phase !== "cancelled";
  const reading = busy && kind === "chapter";
  const locked = created || (busy && kind === "apply");
  const expanded = open !== null && (reading || texts[open] !== undefined) ? open : null;
  const chosen = preview.chapters.filter((c) => picked[c.index]);
  const total = chosen.reduce((s, c) => s + c.est_secs, 0);
  const restored = chosen.flatMap((c) => removals[c.index]?.items.filter((item) => removals[c.index].selected.includes(item.id)) || []);
  const load = async (index: number) => {
    if (texts[index] !== undefined) return;
    const chapter = await run("chapter", async ({ controller }) => {
      const answer = await speechApi.bookChapter(preview.id, index, controller.signal);
      if (typeof answer.text !== "string" || (answer.removals !== undefined && !Array.isArray(answer.removals))) throw new ApiError("invalid_response", "removals");
      const items = answer.removals === undefined ? [] : answer.removals;
      renderRemovals(answer.text, items, []);
      return { clean: answer.text, items, selected: [] as string[] };
    });
    if (chapter) setDraft((previous) => previous.texts[index] !== undefined ? previous : {
      ...previous, texts: { ...previous.texts, [index]: chapter.clean },
      removals: { ...previous.removals, [index]: chapter },
    });
  };
  const edit = async (index: number) => {
    if (reading) void cancel();
    if (expanded === index) { setOpen(null); return; }
    setOpen(index);
    await load(index);
  };
  const create = async (apply: boolean) => {
    if (!options || busy || created || !chosen.length || (into && apply && !counted)) return;
    const result = await run(apply ? "apply" : "count", async (request) => {
      const r = await speechApi.fromBook({
        into, dry_run: into ? !apply : undefined,
        id: preview.id, name: name.trim() || undefined, voice,
        chapters: chosen.map((c) => ({ index: c.index, title: titles[c.index], text: texts[c.index] })),
        names: namesToDict ? preview.names.map((n) => n.name).filter((n) => names.has(n)) : [],
        dialogue, ...options,
      }, request);
      if (into && !apply) {
        if (!r.stats) throw new ApiError("invalid_response", "stats");
        return { draft, stats: r.stats };
      }
      if (typeof r?.project_id !== "string" || !r.project_id.trim()) throw new ApiError("invalid_response", "project_id");
      return r.project_id;
    }, beforeSubmit);
    if (typeof result === "string") {
      setCreated(true);
      onCreated(result);
    } else if (result) setCount(result);
  };
  const field = "bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={() => { if (!busy || reading) close(); }}>
      <div role="dialog" aria-modal="true" aria-labelledby="book-title" className="w-[min(96vw,860px)] h-[min(90vh,780px)] flex flex-col rounded-xl glass-panel anim-pop" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-center gap-3 px-5 pt-4 pb-3 border-b border-[var(--color-border)]">
          <BookOpen size={16} className="text-[var(--color-accent)]" />
          <h2 id="book-title" className="font-semibold">{t("book.title")}</h2>
          <span className="text-[12px] text-[var(--color-muted)] truncate">{[preview.author, preview.lang.toUpperCase()].filter(Boolean).join(" · ")}</span>
          {(preview.removed.notes > 0 || preview.removed.links > 0) && <span className="text-[11px] text-[var(--color-muted)]">{t("book.removed", { notes: preview.removed.notes - restored.filter((item) => item.kind === "note").length, links: preview.removed.links - restored.filter((item) => item.kind === "link").length })}</span>}
          <button onClick={close} disabled={busy && !reading} {...named(t("a11y.close"))} className="ml-auto text-[var(--color-muted)] hover:text-[var(--color-text)]"><X size={16} /></button>
        </div>
        <fieldset disabled={locked} className="contents">
        <div className="flex flex-wrap items-center gap-2 px-5 py-2.5">
          <input value={name} onChange={(e) => change({ name: e.target.value })} aria-label={t("speech.name")} className={`${field} flex-1 min-w-48 text-[13px]`} />
          <VoicePicker value={voice} onChange={(voice) => change({ voice })} label={t("speech.voice")} />
          <button onClick={() => change({ picked: Object.fromEntries(preview.chapters.map((c) => [c.index, true])) })} className="px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] hover:border-[var(--color-accent)]">{t("book.all")}</button>
          <button onClick={() => change({ picked: Object.fromEntries(preview.chapters.map((c) => [c.index, !c.skip])) })} className="px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] hover:border-[var(--color-accent)]">{t("book.suggested")}</button>
        </div>
        <ol className="flex-1 min-h-0 overflow-y-auto px-5 pb-3 space-y-1">
          {preview.chapters.map((c) => (
            <li key={c.index} className={`rounded-lg border ${picked[c.index] ? "border-[var(--color-border)]" : "border-dashed border-[var(--color-border)] opacity-60"}`}>
              <div className="flex items-center gap-2 px-2 py-1.5">
                <input type="checkbox" checked={!!picked[c.index]} onChange={(e) => change({ picked: { ...picked, [c.index]: e.target.checked } })} {...named(t("book.voiceIt"))} className="w-4 h-4 accent-[var(--color-accent)]" />
                <input value={titles[c.index] ?? ""} onChange={(e) => change({ titles: { ...titles, [c.index]: e.target.value } })} placeholder={t("book.untitled")} aria-label={t("book.chapterTitle")} className={`${field} flex-1 min-w-0`} />
                {c.skip && <Tip text={t("book.skipHint")}><span className="text-[10px] text-[var(--color-warn)]">{t(`book.skip_${c.skip}`)}</span></Tip>}
                <span className="w-24 text-right text-[11px] tabnum text-[var(--color-muted)]">{duration(c.est_secs)}</span>
                <button disabled={busy && !reading} onClick={() => void edit(c.index)} aria-expanded={expanded === c.index} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("book.editText"))}><ChevronDown size={13} className={expanded === c.index ? "rotate-180" : ""} /></button>
              </div>
              {(preview.removed.notes > 0 || preview.removed.links > 0) && <button type="button" disabled={busy} aria-expanded={details === c.index} className="mx-2 mb-1 text-[12px] underline disabled:opacity-50" onClick={() => {
                if (details === c.index) { setDetails(null); return; }
                setDetails(c.index);
                void load(c.index);
              }}>{t("idea04.details")}</button>}
              {details === c.index && removals[c.index] && <BookRemovals removals={removals[c.index].items} selected={removals[c.index].selected}
                blocked={texts[c.index] !== renderRemovals(removals[c.index].clean, removals[c.index].items, removals[c.index].selected)}
                onChange={(selected) => {
                  const chapter = removals[c.index];
                  change({ removals: { ...removals, [c.index]: { ...chapter, selected } }, texts: { ...texts, [c.index]: renderRemovals(chapter.clean, chapter.items, selected) } });
                }} />}
              {expanded === c.index ? (
                texts[c.index] === undefined ? <Loader2 size={13} className="m-2 animate-spin text-[var(--color-muted)]" /> : (
                  <div className="dictation-field mx-2 mb-2">
                    <textarea ref={chapterArea} value={textareaText(texts[c.index])} onChange={(e) => editText(c.index, e.target.value)} rows={10} aria-label={t("book.chapterText")}
                      className={`${field} resize-y leading-relaxed text-[12px]`} />
                    <FieldDictation inset area={chapterArea} value={texts[c.index]} onChange={text => editText(c.index, text)}
                      targetKey={`${preview.id}:${c.index}`} disabled={locked} />
                  </div>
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
              <input type="checkbox" checked={namesToDict} onChange={(e) => change({ namesToDict: e.target.checked })} className="w-3.5 h-3.5 accent-[var(--color-accent)]" />
              {t("book.namesToDict", { n: names.size })}
            </label>
            {namesToDict && (
              <div className="flex flex-wrap gap-1 max-h-20 overflow-y-auto">
                {preview.names.map((n) => {
                  const on = names.has(n.name);
                  return (
                    <button key={n.name} type="button" aria-pressed={on} onClick={() => {
                      const next = new Set(names);
                      if (on) next.delete(n.name); else next.add(n.name);
                      change({ names: next });
                    }}
                      className={`px-2 py-0.5 rounded-md border text-[11px] ${on ? "border-[var(--color-accent)] text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-muted)] line-through"}`}>{n.name} <span className="tabnum text-[var(--color-muted)]">{n.count}</span></button>
                  );
                })}
              </div>
            )}
          </div>
        )}
        <label className="flex items-start gap-2 px-5 py-2 border-t border-[var(--color-border)] text-[12px] cursor-pointer">
          <input type="checkbox" checked={dialogue} onChange={(e) => change({ dialogue: e.target.checked })} className="mt-0.5 w-3.5 h-3.5 accent-[var(--color-accent)]" />
          <span>{t("book.dialogue")}<span className="block text-[11px] text-[var(--color-muted)]">{t("book.dialogueHint")}</span></span>
        </label>
        <div className="px-5 pb-2">
          <FileBlockField source="book" limit={draft.limit} onChange={(limit) => change({ limit })} />
        </div>
        </fieldset>
        <div className="flex flex-wrap items-center gap-3 px-5 py-3 border-t border-[var(--color-border)]">
          <span className="text-[12px] text-[var(--color-muted)]">{t("book.summary", { n: chosen.length, of: preview.chapters.length, time: duration(total) })}</span>
          {phase && (
            <>
              <span role="status" className="text-[12px]">
                {phase === "canceling" ? t("jobs.cancelling") : phase === "cancelled" ? t("jobs.state.cancelled")
                  : reading ? t("book.loadingChapter") : kind === "count" ? t("book.counting") : t("book.importing")}
              </span>
              {busy && <button disabled={phase === "canceling"} onClick={() => void cancel()} className="text-[12px] text-[var(--color-accent)] underline">{t("common.cancel")}</button>}
            </>
          )}
          {error && <span role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</span>}
          {into && counted ? (
            <>
              <span role="status" className="basis-full text-[12px]">{t("book.rebuildCounts", counted)}</span>
              <button onClick={() => setCount(null)} disabled={busy || created} className="ml-auto px-3 py-2 rounded-lg border border-[var(--color-border)] text-[13px] hover:border-[var(--color-accent)]">{t("book.rebuildBack")}</button>
              <button onClick={() => void create(true)} disabled={busy || created} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
                {busy && !reading && <Loader2 size={14} className="animate-spin" />}{t("book.rebuildApply")}
              </button>
            </>
          ) : (
            <button onClick={() => void create(!into)} disabled={!options || busy || created || !chosen.length} className="ml-auto inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
              {busy && !reading && <Loader2 size={14} className="animate-spin" />}{into ? t("book.rebuild") : t("book.create")}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
