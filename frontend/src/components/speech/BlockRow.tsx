import { useId, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { ArrowDown, ArrowUp, AudioLines, ChevronDown, Combine, Ellipsis, Eye, EyeOff, GripVertical, Loader2, Pause, Pin, Play, Plus, RefreshCw, Scale, Scissors, SlidersHorizontal, SpellCheck, Square, Trash2, X } from "lucide-react";
import { activeTake, cueTime, manualStressChoices, MARKERS, speechApi, withCase, type Block, type BlockState, type Chapter, type Marker, type QcCheck, type SpeechParams, type StressWord, type Take } from "../../lib/speech";
import { api } from "../../lib/api";
import { type blockSeed, chapterVoiceOf, setChapterVoice } from "../../lib/blockEdits";
import type { EditorModel } from "./ProjectEditor";
import { named } from "../../lib/a11y";
import { RowHold, useRowRetention } from "../../lib/rowRetention";
import { useSortable } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import VoicePicker from "./VoicePicker";
import type { VariantChoices } from "./VoiceVariants";
import OwnParams from "./OwnParams";
import { type VoxParent } from "../../lib/voxAdapterChoice";
import { referenceProblem } from "../../lib/speech";
import { openSettings } from "../../lib/settingsNav";
import { engineLanguages } from "./langs";
import EngineSelect from "./EngineSelect";
import DeliveryDialog from "./DeliveryDialog";
import ActingHelp from "../performance/ActingHelp";
import IpaReadingText from "./IpaReadingText";
import { ActingContext } from "../../lib/performance/editor";
import { ipaClient, type IpaView } from "../../lib/ipaAnnotations";
import ExpressionLibrary from "./ExpressionLibrary";
import type { TagTarget } from "./BlockTagMenu";
import { useEngines } from "../../lib/engines";
import PrepareView from "./PrepareView";
import RefTrim from "../voices/RefTrim";
import HeardDiff from "./HeardDiff";
import { cues, spans, withoutCue, type Cue } from "../../lib/prosody";
import { wordAt, wordTimes } from "../../lib/readAlong";
import Hint, { Tip } from "../Hint";
import { DictateButton } from "./BlockDictation";
import FieldDictation from "../FieldDictation";
import { textareaText } from "../../lib/textareaSource";
import { TakeProtection, type TakeAccess } from "./HistoryDialog";
import SampleCapture from "../performance/SampleCapture";

/** A click that lands on one of these belongs to the control, not to the row's empty space: the row only moves its
 * panel to it. The voice list's options are divs portaled out of the row, so the roles carry them like the tag name does
 * the row's own controls. */
const ROW_CONTROLS = "input, textarea, button, a, select, summary, label, [contenteditable='true'], [role='option'], [role='listbox']";

function acceptsBlockMenu(row: HTMLElement, target: EventTarget): target is Element {
  if (!(target instanceof Element) || !row.contains(target)
    || target.closest("input, textarea, select, [contenteditable], [role='listbox'], [role='option']")) return false;
  const picked = window.getSelection();
  return !picked || picked.isCollapsed || !picked.toString().trim();
}

function editableVoice(block: Chapter["blocks"][number]) {
  return !block.own_ref && block.pinned == null && block.review !== "approved";
}

export function ChapterVoicePicker({ model, chapter, engine, errorText }: {
  model: EditorModel;
  chapter: Chapter;
  engine: string;
  errorText: (error: unknown) => string;
}) {
  const { t, edit, engines, setJobError } = model;
  const pending = useRef<symbol | null>(null);
  useLayoutEffect(() => () => { pending.current = null; }, [model.pid, chapter.id, engine]);
  if (!chapter.blocks.some(editableVoice)) return null;
  const choose = async (voice: string | null) => {
    const request = Symbol();
    pending.current = request;
    if (!chapter.blocks.some(block => editableVoice(block) && block.voice !== voice)) return;
    const caps = engines?.find(item => item.id === engine);
    const available = new Set(caps?.presets.map(preset => preset.id));
    if (voice !== null && !available.has(voice)) {
      if (caps?.presets.length && caps.clone === "none") return;
      try {
        const listing = await api.voices();
        if (pending.current !== request) return;
        for (const entry of listing.voices) available.add(entry.name);
      } catch (error) {
        if (pending.current === request) setJobError(errorText(error));
        return;
      }
    }
    if (voice !== null && !available.has(voice)) {
      setJobError(t("speech.voiceMissing", { name: voice }));
      return;
    }
    edit(project => {
      const current = project.chapters.find(item => item.id === chapter.id);
      if (current) setChapterVoice(current, voice, { project, engine, available });
      return project;
    });
  };
  return (
    <>
      <span className="text-[11px] text-[var(--color-muted)]">{t("speech.chapterVoice")} <Hint text={t("speech.chapterVoiceHint")} /></span>
      <VoicePicker engine={engine} value={chapterVoiceOf(chapter)} onChange={choose}
        inherit={t("speech.voiceAsCast")} label={t("speech.chapterVoice")}
        className="w-52 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2 py-1 text-[11px]" />
    </>
  );
}

const STATE_DOT: Record<BlockState | "rendering", string> = {
  pending: "bg-[var(--color-muted)]",
  ready: "bg-[var(--color-accent)]",
  stale: "bg-[var(--color-warn)]",
  failed: "bg-[var(--color-bad)]",
  skipped: "bg-transparent border border-[var(--color-border)]",
  rendering: "bg-[var(--color-accent)] animate-pulse",
};

export type BlockActions = {
  stressEditor?: import("./DeliveryDialog").StressEditor;
  locked?: boolean;
  takeAccess?: (n: number) => TakeAccess | null;
  history?: () => void;
  setText: (text: string) => void;
  setExpression: (text: string) => void;
  patch: (change: Partial<Block>) => void;
  split: (at: number) => void;
  mergeNext: () => void;
  insertAfter: () => void;
  move: (dir: -1 | 1) => void;
  remove: () => void;
  synth: (force: boolean) => void;
  /** Stops the voicing run this block is part of: the button that starts it becomes the stop button while it runs. */
  cancel: () => void;
  restart?: () => void;
  play: () => void;
  /** Plays take n, or switches between it and the active take from the same moment while this block plays. */
  ab: (n: number) => void;
  playFrom: () => void;
  /** Selects this block; `range` keeps what lies between it and the last clicked block, `toggle` adds or drops it. */
  select: (range: boolean, toggle: boolean) => void;
  stress: () => void;
  pick: (w: StressWord, value: string) => void;
  /** Opens or closes this block's panel; only one is open at a time. */
  panel: (open: boolean) => void;
  /** The user is in this block: an open side panel moves to it. */
  focus: () => void;
  /** The user left this block: its row may leave the filter's view again. */
  release: () => void;
  /** Uploads a clip as this block's own reference; its text is recognised, and with `keep` the clip itself becomes the block's take. */
  ownRef: (file: File, whole: boolean, keep: boolean) => Promise<void>;
  recording?: "uploading" | "reading" | "opening" | "retry";
  rereadRecording?: () => void;
  /** Opens the blind comparison of two engines on this block. */
  compare: () => void;
  /** Voices again only the phrase selected in the block's text. */
  fragment: () => void;
  /** Opens this block's actions menu at the pointer. */
  menu: (x: number, y: number, target?: TagTarget) => void;
};

/** A/B of two takes: the button switches between the active take and the chosen one from the same moment. */
/** Recognition heard the take otherwise than its text: a clean match says nothing the block's status does not. */
const heardOff = (qc: QcCheck) => qc.text_checked !== false && qc.inserted + qc.deleted + qc.substituted > 0;

function TakeCompare({ block, active, playingTake, onAB }: { block: Block; active: number; playingTake: number | null; onAB: (n: number) => void }) {
  const { t } = useTranslation();
  const others = block.takes.filter((tk) => tk.n !== active).reverse();
  const [chosen, setChosen] = useState<number | null>(null);
  const other = others.find((tk) => tk.n === chosen)?.n ?? others[0].n;
  return (
    <label className="text-[11px] text-[var(--color-muted)]">{t("speech.abWith")} <Hint text={t("hint.abWith")} />
      <div className="mt-1 flex items-center gap-1">
        <select value={other} onChange={(e) => setChosen(Number(e.target.value))} aria-label={t("speech.abWith")}
          className="flex-1 min-w-0 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]">
          {others.map((tk) => <option key={tk.n} value={tk.n}>#{tk.n} · {tk.duration.toFixed(1)}{t("settings.sec")}{tk.qc ? ` · ${t("speech.takeWer", { wer: Math.round(tk.qc.wer * 100) })}` : ""}</option>)}
        </select>
        <button onClick={() => onAB(other)} aria-pressed={playingTake != null}
          className={`px-2 py-1 rounded-md border text-[11px] font-semibold tabnum ${playingTake != null ? "border-[var(--color-accent)] text-[var(--color-accent)]" : "border-[var(--color-border)] text-[var(--color-text)] hover:border-[var(--color-accent)]"}`}
          {...named(t("speech.abHint", { a: active, b: other }))}>{playingTake == null ? t("speech.ab") : `#${playingTake}`}</button>
      </div>
    </label>
  );
}

/** The word of the block sounding now, while `active`: followed frame by frame, the row redrawn only when it changes. */
function useSpokenWord(audio: React.RefObject<HTMLAudioElement | null> | undefined, text: string, take: Take | null, active: boolean): [number, number] | null {
  const [word, setWord] = useState<[number, number] | null>(null);
  const times = useMemo(() => (take && (!take.text || take.text === text) ? wordTimes(text, take.duration, take.qc?.timed) : []), [text, take]);
  useEffect(() => {
    if (!active || !audio || !times.length) return;
    let frame = 0;
    let last = "";
    const tick = () => {
      const at = audio.current ? wordAt(times, audio.current.currentTime) : null;
      const k = at ? at.join(":") : "";
      if (k !== last) { last = k; setWord(at); }
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [active, audio, times]);
  return active && audio && times.length ? word : null;
}

function AutoText({ value, onCommit, label, inputRef, stale, locked, reading, found, foundHere, editingDelivery }: { value: string; onCommit: (v: string) => void; label: string; inputRef: React.RefObject<HTMLTextAreaElement | null>; stale: boolean; locked: boolean; reading: [number, number] | null; found: RegExp | null; foundHere: boolean; editingDelivery: boolean }) {
  const [draft, setDraft] = useState(value);
  const [seen, setSeen] = useState(value);
  if (value !== seen) { setSeen(value); setDraft(value); }
  useLayoutEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    const fit = () => { el.style.height = "auto"; el.style.height = `${el.scrollHeight}px`; };
    fit();
    let width = el.clientWidth;
    const watch = new ResizeObserver(() => { if (el.clientWidth !== width) { width = el.clientWidth; fit(); } });
    watch.observe(el);
    return () => watch.disconnect();
  }, [draft, inputRef]);
  // The row is redrawn while a listen plays, and the commit callback changes with every draw: the debounce reads the
  // newest one through a ref, or a redraw would keep moving the commit past the typing it is waiting for.
  const commit = useRef(onCommit);
  useEffect(() => { commit.current = onCommit; });
  useEffect(() => {
    if (draft === value || editingDelivery || locked) return;
    const timer = window.setTimeout(() => commit.current(draft), 700);
    return () => window.clearTimeout(timer);
  }, [draft, value, editingDelivery, locked]);
  const marks = useMemo(() => [
    ...cues(draft),
    ...(reading && draft === value ? [{ kind: "read" as const, from: reading[0], to: reading[1] }] : []),
    ...(found ? [...draft.matchAll(found)].filter((m) => m[0].length > 0).map((m) => ({ kind: "found" as const, from: m.index ?? 0, to: (m.index ?? 0) + m[0].length })) : []),
  ], [draft, value, reading, found]);
  const area = (
    <textarea ref={inputRef} value={textareaText(draft)} rows={1} aria-label={label} spellCheck readOnly={locked}
      onChange={(e) => { delete e.currentTarget.dataset.expressionUndo; setDraft(e.target.value); }}
      onBlur={() => { if (!editingDelivery && !locked && draft !== value) onCommit(draft); }}
      className={`relative block w-full resize-none overflow-hidden bg-transparent text-[14px] leading-relaxed focus:outline-none placeholder:text-[var(--color-muted)] ${stale ? "underline decoration-dotted decoration-[var(--color-warn)] underline-offset-4" : ""}`} />
  );
  return (
    <div className="relative">
      {marks.length > 0 && <div aria-hidden className="absolute inset-0 pointer-events-none whitespace-pre-wrap [overflow-wrap:break-word] text-[14px] leading-relaxed text-transparent">
        {spans(draft, marks).map((s, k) => {
          if (s.kinds.includes("read")) return <span key={k} className="rounded-sm" style={{ background: "color-mix(in srgb, var(--color-accent) 35%, transparent)" }}>{s.text}</span>;
          if (s.kinds.includes("found")) return <span key={k} className={`rounded-sm ${foundHere ? "bg-[color-mix(in_oklab,var(--color-warn)_45%,transparent)]" : "bg-[color-mix(in_oklab,var(--color-warn)_20%,transparent)]"}`}>{s.text}</span>;
          const kind = s.kinds[s.kinds.length - 1];
          return kind
            ? <span key={k} className="rounded-sm underline decoration-2 underline-offset-[5px]" style={{ textDecorationColor: `var(--color-cue-${kind})`, background: `color-mix(in srgb, var(--color-cue-${kind}) 20%, transparent)` }}>{s.text}</span>
            : s.text;
        })}
        {"​"}
      </div>}
      {area}
    </div>
  );
}

/** The block's prosody cues under its text, coloured as in the text: a click selects what a cue covers, × takes it off. */
function CueList({ text, value, locked, onChange }: { text: React.RefObject<HTMLTextAreaElement | null>; value: string; locked: boolean; onChange: (v: string) => void }) {
  const { t } = useTranslation();
  const list = useMemo(() => cues(value), [value]);
  if (!list.length) return null;
  const excerpt = (c: Cue) => {
    const s = value.slice(c.from, c.to).replace(/\[[^\]]*\]|<[^<>]*>|\*\*/g, "").replace(/\s+/g, " ").trim();
    return s.length > 28 ? `${s.slice(0, 27)}…` : s;
  };
  return (
    <ul aria-label={t("prosody.title")} className="mt-1 flex flex-wrap gap-1 text-[11px]">
      {list.map((c, k) => (
        <li key={`${c.kind}-${c.from}-${k}`} className="inline-flex items-center gap-1 rounded-md border border-[var(--color-border)] pl-1.5 pr-0.5 py-0.5">
          <span className="w-2 h-2 rounded-sm shrink-0" style={{ background: `var(--color-cue-${c.kind})` }} />
          <button onClick={() => { const el = text.current; if (el && el.value === value) { el.focus(); el.setSelectionRange(c.from, c.to); } }} className="text-left hover:text-[var(--color-accent)]">
            {t(`prosody.${c.key}`, { value: c.value })}{c.kind !== "pause" && excerpt(c) ? ` «${excerpt(c)}»` : ""}
          </button>
          {!locked && <button onClick={() => onChange(withoutCue(value, c))} className="p-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-warn)]" {...named(t("prosody.remove"))}><X size={11} /></button>}
        </li>
      ))}
    </ul>
  );
}

/** A director's turn on a take: what to change, added to the direction the take was made with, makes the next take. */
function RetakeNote({ take, busy, onRun }: { take: Take; busy: boolean; onRun: (note: string) => void }) {
  const { t } = useTranslation();
  const [note, setNote] = useState("");
  const run = () => { const n = note.trim(); if (!n || busy) return; onRun(n); setNote(""); };
  return (
    <div className="text-[11px] text-[var(--color-muted)]">
      <label className="block">{t("speech.retakeNote", { n: take.n })}
        <div className="mt-1 flex items-center gap-1">
          <input value={note} onChange={(e) => setNote(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") run(); }} placeholder={t("speech.retakeNoteHint")}
            className="flex-1 min-w-0 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]" />
          <button onClick={run} disabled={!note.trim() || busy} className="px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] text-[var(--color-text)] hover:border-[var(--color-accent)] disabled:opacity-40">{t("speech.retakeRun")}</button>
        </div>
      </label>
      {take.direction.trim() && <span className="mt-0.5 block italic">{t("speech.retakeChain", { n: take.n, text: take.direction })}</span>}
    </div>
  );
}

export default function BlockRow({ pid, dramaMode, dramaRevision, engine, projectEngine, projectLang, speakerEngine, voice, block, index, state, fit, rendering, playing, playingTake, playhead, simple, variants, inheritedParams, adapterParent, oneVoice, seed, changeEngine, speakers = [], tint, stressing, doubts, selected, selecting, open, side, a, found = null, foundHere = false }: {
  dramaMode?: import("../../lib/speech").DramaMode;
  dramaRevision?: number;
  /** The project search's pattern, highlighted in the text; foundHere: the block the search last went to. */
  found?: RegExp | null;
  foundHere?: boolean;
  pid: string;
  /** The engine that voices this block (its own, its speaker's or the project's). */
  engine: string;
  projectEngine: string;
  /** The project's language: a block without its own speaks it. */
  projectLang: string;
  speakerEngine: string | null;
  speakers?: string[];
  /** The voice this block speaks with, its own or inherited. */
  voice: string | null;
  selected: boolean;
  selecting: boolean;
  /** Whether this block's panel (voice, engine, takes, tags) is open. */
  open: boolean;
  /** Where the open panel goes on a wide screen; null keeps it under the block. */
  side: HTMLElement | null;
  fit?: "fits" | "tight" | "impossible";
  block: Block;
  stressing: boolean;
  doubts: StressWord[];
  index: number;
  state: BlockState;
  rendering: boolean;
  playing: boolean;
  /** The take sounding now while this block plays. */
  playingTake: number | null;
  /** The player this block sounds in while it plays, to follow the word being read. */
  playhead?: React.RefObject<HTMLAudioElement | null>;
  /** The beginner's mode: the panel keeps what voicing a block needs and leaves out notes, review, tags and own refs. */
  simple: boolean;
  /** The sampling the block gets from its speaker or the project when it has none of its own. */
  inheritedParams: SpeechParams;
  adapterParent?: VoxParent;
  oneVoice?: boolean;
  seed?: ReturnType<typeof blockSeed>;
  changeEngine?: BlockActions["patch"];
  /** The character's variants this block can speak with: its base voice, the voice it gets from its speaker, and each variant. */
  variants: VariantChoices | null;
  tint: string;
  a: BlockActions;
}) {
  const { t } = useTranslation();
  const [speakerListOpen, setSpeakerListOpen] = useState(false);
  const { attributes, listeners, setNodeRef, setActivatorNodeRef, transform, transition, isDragging } = useSortable({ id: block.id });
  const [howRead, setHowRead] = useState(false);
  const acting = useContext(ActingContext);
  const roleId = acting?.pid === pid ? acting.scopes.get(block.id)?.role : undefined;
  const request = acting?.pid === pid && !block.hidden ? acting.ipa : null;
  const revision = acting?.revision;
  const ipaTarget = useMemo(() => request && revision !== undefined
    ? { pid, block_id: block.id, text: block.text, rev: revision } : null,
  [request, revision, pid, block.id, block.text]);
  const [projection, setProjection] = useState<{ target: typeof ipaTarget; view: IpaView | null }>();
  useEffect(() => {
    if (!open || !ipaTarget || !request) return;
    let live = true;
    ipaClient(request).get(ipaTarget).then(
      view => { if (live) setProjection({ target: ipaTarget, view }); },
      () => { if (live) setProjection({ target: ipaTarget, view: null }); },
    );
    return () => { live = false; };
  }, [open, ipaTarget, request]);
  const ipa = projection?.target === ipaTarget ? projection.view : undefined;
  const text = useRef<HTMLTextAreaElement>(null);
  const lastSelection = useRef<{ value: string; from: number; to: number } | null>(null);
  const pendingTag = useRef<{ text: string; from: number; to: number } | null>(null);
  useLayoutEffect(() => {
    lastSelection.current = null;
    pendingTag.current = null;
  }, [pid, block.id, engine]);
  useLayoutEffect(() => {
    const area = text.current;
    if (lastSelection.current?.value !== textareaText(block.text)) lastSelection.current = null;
    const edit = pendingTag.current;
    pendingTag.current = null;
    if (!area || edit?.text !== block.text) return;
    area.focus();
    area.setSelectionRange(textareaText(edit.text.slice(0, edit.from)).length, textareaText(edit.text.slice(0, edit.to)).length);
    area.dataset.expressionUndo = "true";
  }, [block.text]);
  const openBlockMenu = (x: number, y: number) => {
    const area = text.current;
    if (!area) return a.menu(x, y);
    const range = document.activeElement === area
      ? { from: area.selectionStart, to: area.selectionEnd }
      : lastSelection.current?.value === area.value ? lastSelection.current : null;
    a.menu(x, y, {
      area, engine, source: area.value === textareaText(block.text) ? block.text : area.value,
      range, restore: edit => { pendingTag.current = edit; },
    });
  };
  // The panel is portaled to `side` on a wide screen: its controls are still this row's, and its focus boundary is the
  // row's too.
  const panelRef = useRef<HTMLDivElement | null>(null);
  const panelToggle = useRef<HTMLButtonElement | null>(null);
  const hold = useContext(RowHold);
  const focused = useRef<HTMLElement | null>(null);
  const { cancel, defer } = useRowRetention(() => {
    hold?.(false);
    if (focused.current) {
      focused.current = null;
      a.release();
    }
  });
  useLayoutEffect(() => {
    // Removing a focused control (e.g. closing the side panel) need not fire blur.
    if (focused.current && !focused.current.isConnected) defer(block.id);
  });
  const take = activeTake(block);
  const protectedTakes = open ? block.takes.flatMap(item => {
    const access = a.takeAccess?.(item.n);
    return access ? [<TakeProtection key={item.n} n={item.n} access={access} />] : [];
  }) : [];
  const sounding = (playingTake != null ? block.takes.find((tk) => tk.n === playingTake) : null) ?? take;
  const reading = useSpokenWord(playhead, block.text, sounding, playing);
  const [delivery, setDelivery] = useState<{ value: string; from: number; to: number } | null>(null);
  const opener = useRef<HTMLButtonElement>(null);
  const dialog = useRef<HTMLDialogElement>(null);
  const caps = useEngines()?.find((e) => e.id === engine);
  const lang = block.lang || projectLang;
  const languages = useMemo(() => engineLanguages(caps, lang), [caps, lang]);
  const stressLanguage = !lang || lang === "ru" || lang === "auto";
  const canStress = stressLanguage && !!caps?.reads?.stress;
  const stressLimit = stressLanguage && caps && !caps.reads?.stress
    ? t("ru2a.unsupported", { engine: caps.name }) : null;
  const profile = engine === "audio8" && (block.params ?? inheritedParams).model_profile;
  const profileConflict = profile && profile.request.language && lang && lang !== "auto" && profile.request.language !== lang;
  const languageError = languages.unsupported
    ? t("engineLanguage.unsupported", { lang: lang.toUpperCase(), engine: caps?.name })
    : profileConflict ? t("engineLanguage.conflict") : null;
  const [refusal, setRefusal] = useState("");
  const probe = useRef<symbol | null>(null);
  useLayoutEffect(() => () => { probe.current = null; }, [pid, block, lang, voice, profile, rendering]);
  const trial = async () => {
    if (rendering) { a.cancel(); return; }
    if (!profile) { a.synth(state === "ready"); return; }
    const ticket = Symbol();
    probe.current = ticket;
    try {
      const reason = !caps || caps.unavailable ? "modelSpeech.unsupported"
        : lang && lang !== "auto" && !languages.known ? "engineLanguage.unknown"
        : block.own_ref?.file ? block.own_ref.text.trim() ? null : "speech.voiceTranscriptRequired"
        : referenceProblem(await api.voices(), voice);
      if (ticket !== probe.current) return;
      setRefusal(reason ? t(reason, { engine: caps?.name }) : "");
      if (!reason) a.synth(state === "ready");
    } catch (error) {
      if (ticket === probe.current) setRefusal(t("voice.catalogFailed", { error: String(error) }));
    }
  };
  const shown: BlockState | "rendering" = rendering ? "rendering" : state;
  const icon = "p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] hover:bg-[var(--color-surface-2)] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)] disabled:opacity-30";
  // Focusing the row can move an open side panel here before click. Keep the focused button mounted.
  const [insertFocused, setInsertFocused] = useState(false);
  const insertInPanel = open && side !== null && !insertFocused;
  const canFragment = take && (state === "ready" || state === "failed");
  const restart = !block.hidden && state !== "skipped" && a.restart;
  const insertAfter = (
    <Tip text={t("speech.insertAfter")} className="inline-flex max-w-full">
      <button type="button" aria-label={t("speech.insertAfter")}
        onFocus={insertInPanel ? undefined : () => setInsertFocused(true)}
        onBlur={() => setInsertFocused(false)}
        onClick={(e) => { e.stopPropagation(); a.insertAfter(); }}
        className="inline-flex size-6 items-center justify-center rounded-full border border-[var(--color-border)] text-[var(--color-muted)] hover:border-[var(--color-accent)] hover:text-[var(--color-accent)] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]">
        <Plus size={14} className="shrink-0" />
        <span className="sr-only">{t("speech.insertAfter")}</span>
      </button>
    </Tip>
  );
  const panel = open && (
    <div ref={panelRef} data-block-id={block.id} data-role-id={roleId}
      data-mcp-row={side ? `panel of block ${index + 1} ${block.speaker || "-"}` : undefined} className={`@container space-y-2 ${side ? "p-3" : "mx-2 mb-2 @xl/row:ml-[10.25rem] rounded-lg bg-[var(--color-surface-2)]/60 border border-[var(--color-border)] p-2.5"}`}>
      <div className="flex items-center gap-2 pb-1 border-b border-[var(--color-border)]">
        <h3 className="min-w-0 wrap-anywhere text-[12px] font-semibold">
          {t("r34row.line", { n: index + 1 })}
          {block.speaker && <span style={{ color: tint }}> · {block.speaker}</span>}
        </h3>
        {side && <button type="button" onClick={() => a.panel(false)} className={`${icon} ml-auto`} {...named(t("a11y.close"))}><X size={14} /></button>}
      </div>
      {!simple && <details open={howRead} onToggle={(e) => setHowRead(e.currentTarget.open)} className="rounded-md border border-[var(--color-border)] px-2 py-1.5">
        <summary className="cursor-pointer text-[12px] focus-visible:outline-2">{t("speech.howRead")} <Hint text={t("hint.howRead")} /></summary>
        {howRead && <div className="mt-2"><PrepareView pid={pid} block={block.id} text={block.text} engine={engine} ipa={ipa}
          trial={dramaMode === undefined ? undefined : { mode: dramaMode, revision: dramaRevision, take,
            start: block.start, end: block.end, pause_ms: block.pause_ms, cut_previous: block.cut_previous }} /></div>}
      </details>}
      <div className="grid gap-2 @md:grid-cols-2 @2xl:grid-cols-4">
        <VoicePicker engine={engine} value={block.voice} onChange={(v) => a.patch({ voice: v })} inherit={t("speech.voiceAsCast")} label={t("speech.blockVoice")}
          block={{ voice, lang, ownRef: block.own_ref, matchPrevious: !!block.match_previous, variants }}
          className="mt-1 w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]" />
        <label className="text-[11px] text-[var(--color-muted)]">{t("speech.blockEngine")}
          <EngineSelect value={block.engine ?? null} projectEngine={projectEngine} inheritEngine={speakerEngine ?? projectEngine} voice={voice} lang={lang} onChange={(engine) => (changeEngine ?? a.patch)({ engine })}
            inherit={speakerEngine ? t("speech.engineAsSpeaker") : t("speech.engineAsProject")} label={t("speech.blockEngine")}
            className="mt-1 w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]" />
        </label>
        <label className="text-[11px] text-[var(--color-muted)]">{t("speech.blockLang")} <Hint text={t("hint.blockLang")} />
          <select value={block.lang ?? ""} onChange={(e) => a.patch({ lang: e.target.value })} aria-label={t("speech.blockLang")} aria-invalid={!!languageError}
            className="mt-1 w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]">
            <option value="">{t("speech.blockLangProject")} · {projectLang && projectLang !== "auto" ? projectLang.toUpperCase() : t("speech.langAuto")}</option>
            {block.lang && languages.extra && <option value={block.lang} disabled={languages.unsupported}>{block.lang.toUpperCase()}</option>}
            {languages.choices.map((l) => <option key={l} value={l}>{l === "auto" ? t("speech.langAuto") : l.toUpperCase()}</option>)}
          </select>
          {!languages.known && <span role="status">{t("engineLanguage.unknown")}</span>}
        </label>
        <button type="button" ref={opener} aria-haspopup="dialog" disabled={block.review === "approved" && !request}
          onMouseDown={e => e.preventDefault()} onClick={() => {
            const area = text.current!;
            setDelivery({ value: area.value, from: area.selectionStart, to: area.selectionEnd });
          }}
          className="rounded-md border border-[var(--color-border)] px-2 py-1 text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40">
          {t("speech.deliveryOpen")}
        </button>
        <ActingHelp speaker={block.speaker} blockId={block.id} />
        <label className="text-[11px] text-[var(--color-muted)]">{t("speech.takes")} <Hint text={t("hint.takes")} />
          <div className="mt-1 flex items-center gap-1">
            <select value={block.active ?? ""} onChange={(e) => {
              const active = e.target.value ? Number(e.target.value) : null;
              if (!a.locked && (active === null || !a.takeAccess?.(active))) a.patch({ active });
            }} disabled={a.locked || !block.takes.length} aria-label={t("speech.takes")}
              className="flex-1 min-w-0 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]">
              {!block.takes.length && <option value="">—</option>}
              {[...block.takes].reverse().map((tk) => <option key={tk.n} value={tk.n} disabled={!!a.takeAccess?.(tk.n)}>#{tk.n} · {tk.duration.toFixed(1)}{t("settings.sec")}{tk.qc ? ` · ${t("speech.takeWer", { wer: Math.round(tk.qc.wer * 100) })}` : ""}{tk.n === block.pinned ? ` · ${t("speech.pinned")}` : ""}</option>)}
            </select>
            <button onClick={() => a.patch({ pinned: block.pinned === block.active ? null : block.active })} disabled={a.locked || block.active == null} aria-pressed={block.pinned != null && block.pinned === block.active}
              className={`p-1 rounded-md ${block.pinned != null && block.pinned === block.active ? "text-[var(--color-accent)]" : "text-[var(--color-muted)]"} hover:text-[var(--color-text)] disabled:opacity-30`} {...named(t("speech.pinTake"))}><Pin size={13} /></button>
          </div>
        </label>
        {!simple && (
          <div className="col-span-full">
            <OwnParams pid={pid} oneVoice={oneVoice} adapterParent={adapterParent} engine={engine} value={block.params} inherited={inheritedParams} seed={seed} label={t("speech.ownParamsBlock")} onChange={(v) => a.patch({ params: v })} />
          </div>
        )}
        {block.takes.length > 1 && take && <TakeCompare block={block} active={take.n} playingTake={playingTake} onAB={a.ab} />}
        {protectedTakes.length > 0 && <div className="col-span-full space-y-1">
          {protectedTakes}
          <button type="button" onClick={a.history} className={icon + " text-[11px]"}>{t("history.open")}</button>
        </div>}
        {!simple && (
          <div className="col-span-full">
            <Tip text={t("ab.hint")}><button onClick={a.compare} disabled={a.locked || !block.text.trim()} className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40"><Scale size={13} />{t("ab.open")}</button></Tip>
          </div>
        )}
      </div>
      {!simple && caps && <ExpressionLibrary key={engine} caps={caps} area={text} value={block.text}
        locked={!!a.locked || block.review === "approved"} commit={a.setExpression} />}
      {!simple && <div className="flex flex-wrap items-end gap-2">
        <label className="flex-1 min-w-48 text-[11px] text-[var(--color-muted)]">{t("speech.note")}
          <input value={block.note} onChange={(e) => a.patch({ note: e.target.value })} placeholder={t("speech.noteHint")}
            className="mt-1 w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]" />
        </label>
        <div role="radiogroup" aria-label={t("speech.marker")} className="flex items-center gap-1 pb-1">
          <button role="radio" aria-checked={!block.marker} onClick={() => a.patch({ marker: "" })} className={`w-4 h-4 rounded-sm border ${!block.marker ? "border-[var(--color-text)]" : "border-[var(--color-border)]"}`} {...named(t("speech.markerNone"))} />
          {(Object.keys(MARKERS) as Marker[]).map((m) => (
            <button key={m} role="radio" aria-checked={block.marker === m} onClick={() => a.patch({ marker: m })} {...named(t(`speech.marker_${m}`))}
              className={`w-4 h-4 rounded-sm border-2 ${block.marker === m ? "border-[var(--color-text)]" : "border-transparent"}`} style={{ background: MARKERS[m] }} />
          ))}
        </div>
      </div>}
      <label className="block text-[11px] text-[var(--color-muted)]">{t("speech.direction")} <Hint text={t("hint.direction")} />
        <input readOnly value={block.direction} placeholder={t("speech.directionHint")}
          className="mt-1 w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] text-[var(--color-text)]" />
      </label>
      {caps?.direction && take && <RetakeNote take={take} busy={rendering || !!a.locked} onRun={(note) => { a.patch({ direction: [take.direction.trim(), note].filter(Boolean).join("; ") }); a.synth(true); }} />}
      {!simple && <>
      <div role="radiogroup" aria-label={t("review.title")} className="flex flex-wrap items-center gap-1 text-[11px]">
        <span className="text-[var(--color-muted)] mr-1">{t("review.title")} <Hint text={t("hint.review")} /></span>
        {(["", "approved", "fix"] as const).map((r) => (
          <button key={r || "none"} disabled={a.locked} role="radio" aria-checked={(block.review ?? "") === r} onClick={() => a.patch({ review: r })}
            className={`px-2 py-0.5 rounded-md border ${(block.review ?? "") === r ? "border-[var(--color-accent)] text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>{t(r ? `review.${r}` : "review.none")}</button>
        ))}
      </div>
      <WordNoteField block={block} a={a} text={text} />
      <SampleCapture pid={pid} block={block} lang={lang} locked={!!a.locked || rendering} />
      <OwnRefField pid={pid} block={block} a={a} />
      {take && !a.locked && (
        <details className="rounded-md border border-[var(--color-border)] px-2 py-1.5">
          <summary className="cursor-pointer text-[11px] text-[var(--color-muted)]">{take.cut ? t("speech.takeEdgesSet", { n: take.n, a: take.cut[0].toFixed(1), z: take.cut[1].toFixed(1) }) : t("speech.takeEdges", { n: take.n })} <Hint text={t("hint.takeEdges")} /></summary>
          <div className="mt-2">
            <RefTrim url={speechApi.takeUrl(pid, take.file)} initial={take.cut ?? null} busy={false}
              onApply={(a0, z) => a.patch({ takes: block.takes.map((tk) => (tk.n === take.n ? { ...tk, cut: [Math.round(a0 * 100) / 100, Math.round(z * 100) / 100] as [number, number] } : tk)) })}
              onReset={() => a.patch({ takes: block.takes.map((tk) => (tk.n === take.n ? { ...tk, cut: null } : tk)) })} />
          </div>
        </details>
      )}
      </>}
      <div className="flex flex-wrap gap-1">
        <button onClick={() => a.split(text.current?.selectionStart ?? block.text.length)} className={icon + " inline-flex items-center gap-1 text-[11px]"}><Scissors size={12} />{t("speech.split")}</button>
        <button onClick={a.mergeNext} className={icon + " inline-flex items-center gap-1 text-[11px]"}><Combine size={12} />{t("speech.mergeNext")}</button>
        {insertInPanel && insertAfter}
        <Tip text={stressLimit ?? t("speech.stressAllHint")}><button onClick={a.stress} disabled={stressing || !canStress} className={icon + " inline-flex items-center gap-1 text-[11px]"}>
          {stressing ? <Loader2 size={12} className="animate-spin" /> : <SpellCheck size={12} />}{t("speech.stressBlock")}
        </button></Tip>
        {stressLimit && <span className="self-center text-[11px] text-[var(--color-warn)]">{stressLimit}</span>}
        <button onClick={() => a.move(-1)} className={icon} {...named(t("speech.moveUp"))}><ArrowUp size={12} /></button>
        <button onClick={() => a.move(1)} className={icon} {...named(t("speech.moveDown"))}><ArrowDown size={12} /></button>
        <button onClick={() => a.patch({ hidden: !block.hidden })} className={icon + " inline-flex items-center gap-1 text-[11px]"}>{block.hidden ? <Eye size={12} /> : <EyeOff size={12} />}{block.hidden ? t("speech.show") : t("speech.hide")}</button>
        <button onClick={a.playFrom} disabled={!take} className={icon + " inline-flex items-center gap-1 text-[11px]"}><Play size={12} />{t("speech.playFromHere")}</button>
        <button onClick={a.remove} className={icon + " ml-auto inline-flex items-center gap-1 text-[11px] hover:text-[var(--color-warn)]"}><Trash2 size={12} />{t("speech.deleteBlock")}</button>
      </div>
    </div>
  );
  return (
    <li id={`block-${block.id}`} ref={setNodeRef} tabIndex={0} data-block-id={block.id} data-role-id={roleId}
      aria-label={t("speech.blockN", { n: index + 1 })} aria-haspopup="menu" aria-keyshortcuts="Shift+F10 ContextMenu"
      onPointerDownCapture={() => {
        if (!hold || focused.current === document.activeElement) return;
        hold(true);
        defer(block.id);
      }}
      onFocus={(e) => {
        cancel(block.id);
        focused.current = e.target;
        hold?.(true);
        a.focus();
      }}
      onMouseDown={(e) => {
        // A Shift-click takes a range of rows: without this the browser selects the text from the previous click to
        // this one first, and that selection would swallow the range gesture before the click handler sees it.
        const target = e.target as HTMLElement;
        if (e.shiftKey && !target.closest(ROW_CONTROLS)) e.preventDefault();
      }}
      onBlurCapture={e => {
        const area = text.current;
        if (area && e.nativeEvent.target === area) {
          lastSelection.current = { value: area.value, from: area.selectionStart, to: area.selectionEnd };
        }
      }}
      onBlur={(e) => {
        const to = e.relatedTarget;
        // Focus moving inside the portaled panel has not left this block: the panel is drawn in `side`, outside the
        // row's own subtree, so its controls are checked against the panel itself.
        if (to instanceof Node && (e.currentTarget.contains(to) || panelRef.current?.contains(to) || dialog.current?.contains(to))) return;
        defer(block.id);
      }}
      onClick={(e) => {
        // A click on the row's own empty space selects it; Ctrl or Cmd adds or drops it from the selection, Shift
        // selects between it and the last clicked block. A click into a field, a button, an option of the voice list, or
        // on a text selection only moves the panel here.
        const target = e.target as HTMLElement;
        // The open side panel is portaled out of the row's DOM but its clicks still bubble through React: a control
        // inside it (the close button included) must not re-enter the row's focus-retention path.
        if (!e.currentTarget.contains(target) || panelRef.current?.contains(target) || panelToggle.current?.contains(target)) return;
        const picked = window.getSelection();
        if (target.closest(ROW_CONTROLS) || (picked && !picked.isCollapsed && picked.toString().trim())) {
          // A click without DOM focus has no matching blur. Only an existing side panel can keep this row.
          if (!focused.current && !open && side?.firstElementChild) a.panel(true);
          return;
        }
        a.select(e.shiftKey, e.ctrlKey || e.metaKey);
      }}
      onKeyDown={(e) => {
        if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey || isDragging
          || !(e.key === "ContextMenu" || (e.shiftKey && e.key === "F10"))
          || !acceptsBlockMenu(e.currentTarget, e.target)) return;
        e.preventDefault();
        e.stopPropagation();
        if (e.repeat) return;
        const rect = e.target.getBoundingClientRect();
        openBlockMenu(Math.max(0, rect.left) + 8, Math.max(0, rect.top) + 8);
      }}
      onContextMenu={(e) => {
        if (e.defaultPrevented || !acceptsBlockMenu(e.currentTarget, e.target)) return;
        e.preventDefault();
        if (!e.currentTarget.contains(document.activeElement)) e.currentTarget.focus({ preventScroll: true });
        openBlockMenu(e.clientX, e.clientY);
      }}
      data-mcp-row={`block ${index + 1} ${block.speaker || "-"} ${shown}${take ? ` ${take.duration.toFixed(1)}s` : ""}${block.hidden ? " hidden" : ""}: ${block.text.slice(0, 60)}`} style={{ transform: CSS.Transform.toString(transform), transition }}
      className={`group @container/row rounded-xl border transition-colors ${playing ? "border-[var(--color-accent)]" : selected ? "border-[var(--color-accent)]/60 bg-[color-mix(in_oklab,var(--color-accent)_6%,transparent)]" : "border-transparent hover:border-[var(--color-border)]"} ${block.hidden ? "opacity-50" : ""} ${isDragging ? "relative z-10 bg-[var(--color-surface)] shadow-lg" : ""}`}>
      <div className="relative grid grid-cols-[auto_minmax(0,1fr)] @sm/row:grid-cols-[auto_minmax(0,1fr)_auto] gap-x-3 gap-y-1 px-2 py-2 @xl/row:flex @xl/row:gap-3">
        <div className="flex w-6 flex-col items-center gap-1 pt-1 -mr-1">
          <button type="button" ref={setActivatorNodeRef} {...attributes} {...listeners} aria-label={t("speech.drag")} title={t("speech.drag")}
            className="cursor-grab touch-none rounded text-[var(--color-muted)] pointer-fine:opacity-0 pointer-fine:group-hover:opacity-100 focus-visible:opacity-100"><GripVertical size={13} /></button>
          <input type="checkbox" checked={selected} onChange={() => undefined} onClick={(e) => a.select(e.shiftKey, true)} {...named(t("speech.selectBlock"))}
            className={`w-3.5 h-3.5 accent-[var(--color-accent)] ${selecting || selected ? "" : "pointer-fine:opacity-0 pointer-fine:group-hover:opacity-100 focus-visible:opacity-100"}`} />
          {!insertInPanel && insertAfter}
        </div>
        <div className="min-w-0 pt-0.5 flex flex-wrap items-center gap-x-2.5 gap-y-1 @xl/row:block @xl/row:w-40 @xl/row:shrink-0 @xl/row:space-y-1 @3xl/row:w-48">
          <div className="flex items-end gap-1.5 min-w-0">
            <span aria-hidden className="w-7 shrink-0 text-right text-[12px] mono tabnum text-[var(--color-muted)]">{index + 1}</span>
            <div className="min-w-0 w-32 @xl/row:flex-1 flex items-end">
              <label className="min-w-0 flex-1"><span className="sr-only">{t("speech.speaker")}</span>
                <input value={block.speaker} title={block.speaker} placeholder={t("castActions.chooseRole")} onChange={(e) => (changeEngine ?? a.patch)({ speaker: e.target.value })} aria-label={t("speech.speaker")}
                  className="block w-full min-w-0 rounded-l-md border border-transparent bg-transparent px-1 py-1 text-[13px] font-semibold truncate focus:text-clip hover:border-[var(--color-border)] focus:outline-2 focus:outline-[var(--color-accent)]" style={{ color: tint }} />
              </label>
                <select value="" aria-label={t("castActions.chooseRole")} title={t("castActions.chooseRole")}
                  onFocus={() => setSpeakerListOpen(true)} onPointerDown={() => setSpeakerListOpen(true)} onBlur={() => setSpeakerListOpen(false)} onChange={e => { if (e.target.value) (changeEngine ?? a.patch)({ speaker: e.target.value }); }}
                  className="w-6 h-7 shrink-0 rounded-r-md bg-[var(--color-surface)] text-[var(--color-text)] focus:outline-2 focus:outline-[var(--color-accent)]">
                  <option value="" />{speakerListOpen && speakers.map(name => <option key={name} value={name}>{name}</option>)}
                </select>
            </div>
          </div>
          <div className="flex flex-wrap items-center gap-x-1.5 gap-y-0.5 @xl/row:pl-[2.125rem] text-[12px] wrap-anywhere text-[var(--color-muted)]">
            <span className={`w-2 h-2 rounded-full shrink-0 ${STATE_DOT[shown]}`} title={t(`speech.state_${shown}`)} />
            <span>{t(`speech.state_${shown}`)}</span>
            {block.review && <span className={`px-1 rounded ${block.review === "approved" ? "text-[var(--color-accent)]" : "text-[var(--color-warn)]"}`} title={t(`review.${block.review}Hint`)}>{t(`review.${block.review}`)}</span>}
            {take && <span className="mono tabnum ml-auto">{take.duration.toFixed(1)}{t("settings.sec")}</span>}
          </div>
          {block.start != null && block.end != null && (
            <Tip text={t("speech.cueHint")} className="flex"><div className="flex items-center gap-1 @xl/row:pl-[2.125rem] text-[10px] mono tabnum text-[var(--color-muted)]">
              <span>{cueTime(block.start)}–{cueTime(block.end)}</span>
              {fit && fit !== "fits" && <span className={`px-1 rounded ${fit === "tight" ? "text-[var(--color-warn)]" : "text-[var(--color-bad)]"}`} title={t(`speech.fit_${fit}`)}>{fit === "tight" ? "≈" : "!"}</span>}
            </div></Tip>
          )}
          {(block.marker || block.note) && (
            <div className="flex items-center gap-1 min-w-0 @xl/row:pl-[2.125rem] text-[10px] text-[var(--color-muted)]" title={block.note || undefined}>
              {block.marker && <span className="w-2 h-2 rounded-sm shrink-0" style={{ background: MARKERS[block.marker] }} />}
              {block.note && <span className="truncate italic">{block.note}</span>}
            </div>
          )}
        </div>
        <div className="col-span-full @sm/row:order-last min-w-0 @xl/row:order-none @xl/row:flex-1 @xl/row:pt-1">
          <AutoText value={block.text} onCommit={a.setText} label={t("speech.blockText", { n: index + 1 })} inputRef={text} stale={state === "stale"} locked={block.review === "approved"} reading={reading} found={found} foundHere={foundHere} editingDelivery={!!delivery} />
          {ipa === null && open && <p role="alert">{t("ipaRead.error")}</p>}
          {ipaTarget && ipa && (ipa.entries.length > 0 || ipa.stale.length > 0) && <div className="text-[12px]">
            <IpaReadingText target={ipaTarget} view={ipa} />
            {ipa.stale.length > 0 && <p className="text-[var(--color-warn)]">{t("fk051.stale")}</p>}
          </div>}
          <CueList text={text} value={block.text} locked={block.review === "approved"} onChange={a.setText} />
          {canStress && doubts.length > 0 && (
            <StressReview doubts={doubts} disabled={stressing || !!a.locked} pick={a.pick} />
          )}
          {take && take.text && take.text !== block.text && (
            <p className="mt-0.5 flex flex-wrap items-center gap-1.5 text-[11px] text-[var(--color-muted)]">
              <span className="truncate max-w-[60ch]" title={take.text}>{t("speech.takeText", { n: take.n, text: take.text })}</span>
              <button onClick={() => a.patch({ text: take.text, direction: take.direction })} className="px-1.5 rounded border border-[var(--color-border)] hover:border-[var(--color-accent)] hover:text-[var(--color-accent)]">{t("speech.takeTextRestore")}</button>
            </p>
          )}
          {take && (take.fit_stretch > 1.001 || take.fit_lead > 0.001 || take.fit_over) && (
            <p className={`mt-0.5 text-[11px] ${take.fit_over ? "text-[var(--color-bad)]" : "text-[var(--color-muted)]"}`}>
              {[take.fit_lead > 0.001 && t("speech.fitLead", { s: take.fit_lead.toFixed(1) }), take.fit_stretch > 1.001 && t("speech.fitStretch", { k: take.fit_stretch.toFixed(2) }), take.fit_over && t("speech.fitOver")].filter(Boolean).join(" · ")}
            </p>
          )}
          {take?.qc && (heardOff(take.qc) || take.qc.similarity != null || (take.qc.issues ?? []).length > 0) && (
            <p className={`mt-0.5 text-[11px] ${take.qc.passed && take.qc.similar !== false && !(take.qc.issues ?? []).length ? "text-[var(--color-muted)]" : "text-[var(--color-warn)]"}`} title={take.qc.heard || undefined}>
              {[heardOff(take.qc) && t("speech.qcLine", { wer: Math.round(take.qc.wer * 100), ins: take.qc.inserted, del: take.qc.deleted, sub: take.qc.substituted }),
                take.qc.similarity != null && t("speech.qcSimilarity", { s: take.qc.similarity.toFixed(2) }), ...(take.qc.issues ?? []).map((i) => t(`speech.qcIssue_${i}`))].filter(Boolean).join(" · ")}
            </p>
          )}
          {take?.qc?.notes?.length ? <p className="mt-0.5 text-[11px] text-[var(--color-muted)]">{t("speech.qcNotes", { list: take.qc.notes.map((n) => t(`speech.qcNote_${n}`)).join(", ") })}</p> : null}
          {take?.qc && take.qc.text_checked !== false && <HeardDiff off={take.qc.off} className="mt-0.5" />}
          {(block.word_notes?.length ?? 0) > 0 && (
            <ul aria-label={t("speech.wordNotes")} className="mt-1 flex flex-wrap gap-1 text-[11px]">
              {block.word_notes!.map((w, k) => (
                <li key={k} className="inline-flex items-center gap-1 rounded-md border border-[var(--color-border)] pl-1.5 pr-0.5 py-0.5">
                  {w.marker && <span className="w-2 h-2 rounded-sm shrink-0" style={{ background: MARKERS[w.marker] }} />}
                  <button onClick={() => { const el = text.current; const at = el ? el.value.indexOf(w.quote) : -1; if (el && at >= 0) { el.focus(); el.setSelectionRange(at, at + w.quote.length); } }}
                    className="text-left hover:text-[var(--color-accent)]">«{w.quote}» {w.note}</button>
                  <button onClick={() => a.patch({ word_notes: block.word_notes!.filter((_, i) => i !== k) })} className="p-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-warn)]" {...named(t("speech.wordNoteRemove"))}><X size={11} /></button>
                </li>
              ))}
            </ul>
          )}
          {block.error && state === "failed" && <p role="alert" className="mt-1 text-[11px] text-[var(--color-bad)] break-words">{block.error.text}</p>}
          {block.direction && !open && <p className="mt-0.5 text-[11px] text-[var(--color-muted)] italic truncate">{t("speech.directionShort", { text: block.direction })}</p>}
          {profile && refusal && <p role="alert" className="text-xs wrap-anywhere text-warn">{refusal}{" "}
            <button type="button" className="underline" onClick={() => openSettings("models")}>{t("modelSpeech.install")}</button>
          </p>}
          {languageError && <p role="alert" className="text-xs wrap-anywhere text-warn">{languageError}</p>}
        </div>
        <div className="col-span-full @sm/row:col-span-1 flex flex-wrap justify-end items-start gap-0.5 shrink-0 max-w-full justify-self-end @sm/row:w-36">
          <button type="button" onClick={a.play} disabled={!take} className={icon} {...named(playing ? t("speech.stopPlaying") : t("speech.play"))}>{playing ? <Pause size={16} /> : <Play size={16} />}</button>
          <button type="button" onClick={() => void trial()} disabled={!rendering && (a.locked || state === "skipped" || !!languageError)}
            className={`p-1.5 rounded-md bg-[var(--color-surface-2)] hover:outline disabled:opacity-30 ${rendering ? "text-[var(--color-warn)]" : "text-[var(--color-accent)]"}`}
            {...named(rendering ? t("speech.stopVoice") : state === "ready" ? t("speech.newTake") : t("speech.voiceBlock"))}>
            {rendering ? <Square size={16} /> : state === "ready" ? <RefreshCw size={16} /> : <AudioLines size={16} />}
          </button>
          <button type="button" ref={panelToggle} onClick={() => a.panel(!open)} aria-expanded={open} className={icon} {...named(t("speech.blockPanel"))}>{open ? <ChevronDown size={14} className="rotate-180" /> : <SlidersHorizontal size={14} />}</button>
          <div className={`flex items-start ${open || selected || playing || rendering ? "" : "pointer-fine:opacity-0 pointer-fine:group-hover:opacity-100 group-focus-within:opacity-100 has-[details[open]]:opacity-100"}`}>
          <DictateButton pid={pid} block={block} area={text} panel={panelRef} />
          {(canFragment || restart) && <details className="w-7" onKeyDown={event => {
            if (event.key !== "Escape" || !event.currentTarget.open) return;
            event.preventDefault();
            event.stopPropagation();
            event.currentTarget.open = false;
            event.currentTarget.querySelector("summary")!.focus();
          }}>
            <summary className={icon + " cursor-pointer list-none"} {...named(t("speech.blockMenu"))}><Ellipsis size={16} /></summary>
            {canFragment && <button type="button" onClick={a.fragment} disabled={a.locked || rendering || !!a.recording} className={icon} {...named(t("speech.fragmentRevoice"))}><AudioLines size={14} /></button>}
            {restart && <button type="button" onClick={restart} disabled={a.locked} className={icon} {...named(t("pr036edit.restart"))}><RefreshCw size={14} /></button>}
          </details>}
          </div>
        </div>
      </div>
      {open && !side && panel}
      {open && side && createPortal(panel, side)}
      {delivery && <DeliveryDialog pid={pid} block={block} engine={engine} voice={voice} lang={lang} index={index}
        stressEditor={a.stressEditor}
        initial={delivery} dialog={dialog} locked={!!a.locked || rendering} patch={a.patch} close={() => {
          setDelivery(null);
          if (opener.current && !opener.current.disabled) opener.current.focus();
          else text.current?.focus();
        }} />}
    </li>
  );
}

export function StressReview({ doubts, disabled, pick }: {
  doubts: StressWord[];
  disabled: boolean;
  pick: BlockActions["pick"];
}) {
  const { t, i18n } = useTranslation();
  const percent = new Intl.NumberFormat(i18n.language, { style: "percent", maximumFractionDigits: 1 });
  return (
    <div className="mt-1 flex flex-wrap items-center gap-1 text-[11px]">
      <span className="text-[var(--color-muted)]">{t("ru2.review")}</span>
      {doubts.map((w) => (
        <span key={`${w.start}-${w.word}`} title={w.doubt ? t("speech.stressDoubt") : undefined}
          className={`inline-flex flex-wrap items-center gap-0.5 rounded-md border px-1 py-0.5 ${w.doubt || w.yo_choice ? "border-[var(--color-warn)]/60" : "border-[var(--color-border)]"}`}>
          {w.doubt && <span className="text-[var(--color-warn)]">{t("ru2.uncertain")}</span>}
          {w.yo_choice ? (
            <>
              <button type="button" disabled={disabled} onClick={() => pick(w, w.word)} className="px-1 rounded hover:text-[var(--color-accent)]" title={t("speech.stressKeep")}>{w.word}</button>
              <span className="text-[var(--color-muted)]">/</span>
              <button type="button" disabled={disabled} onClick={() => pick(w, w.yo_choice!)} className="px-1 rounded hover:text-[var(--color-accent)]">{w.yo_choice}</button>
            </>
          ) : !w.variants?.length ? manualStressChoices(w.word).map(choice => (
            <button type="button" key={choice} aria-pressed={choice === w.word} disabled={disabled}
              className="px-1 rounded mono hover:text-[var(--color-accent)] focus-visible:outline-2"
              onClick={() => pick(w, choice)}>{choice}</button>
          )) : w.variants.map(([v, p], k) => {
            const shown = withCase(w.word, v);
            return (
              <span key={v} className="inline-flex items-center">
                {k > 0 && <span className="text-[var(--color-muted)] px-0.5">/</span>}
                <button onClick={() => pick(w, shown)} aria-pressed={shown === w.word}
                  disabled={disabled}
                  className={`px-1 rounded mono hover:text-[var(--color-accent)] ${shown === w.word ? "text-[var(--color-accent)]" : ""}`}>{shown} <span className="text-[var(--color-muted)] tabnum">{percent.format(p)}</span></button>
              </span>
            );
          })}
        </span>
      ))}
    </div>
  );
}

/** The block's own reference instead of a voice: a clip with its text; "whole" continues the clip's speech. */
export function OwnRefField({ pid, block, a }: { pid: string; block: Block; a: Pick<BlockActions, "locked" | "patch" | "ownRef" | "recording" | "rereadRecording"> }) {
  const area = useRef<HTMLTextAreaElement>(null);
  const dictationId = useId();
  const { t, i18n } = useTranslation();
  const input = useRef<HTMLInputElement>(null);
  const [whole, setWhole] = useState(false);
  const [keep, setKeep] = useState(false);
  const busy = !!a.recording && a.recording !== "retry";
  const active = activeTake(block);
  const recording = active?.source === "own" || active?.source === "own-fragment" ? active : null;
  const clock = (seconds: number) => seconds.toLocaleString(i18n.language, { maximumFractionDigits: 3 });
  const [error, setError] = useState<string | null>(null);
  const r = block.own_ref;
  const upload = async (f: File) => {
    if (a.recording) return;
    setError(null);
    try { await a.ownRef(f, whole, keep); } catch (e) { setError(e instanceof Error ? e.message : String(e)); }
  };
  const field = "mt-1 w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]";
  return (
    <fieldset disabled={busy} aria-busy={busy} className="rounded-md border border-[var(--color-border)] px-2 py-1.5 space-y-1.5">
      <legend className="px-1 text-[12px] font-semibold">{t("r34row.sample")} <Hint text={t("speech.ownRefHint")} /></legend>
      <p className="text-[12px] text-[var(--color-muted)]">{t("recordedEdit.steps")}</p>
      {recording && <p role="status" className="text-[12px] tabnum">
        {t("recordedEdit.active", { take: recording.n, from: clock(recording.cut?.[0] ?? 0), to: clock(recording.cut?.[1] ?? recording.duration) })}
        {" "}{t(recording.qc?.timed?.length ? "recordedEdit.times" : "recordedEdit.noTimes")}
      </p>}
      {a.recording === "retry" && <button type="button" onClick={() => { setError(null); a.rereadRecording?.(); }}
        className="px-2 py-1.5 rounded border border-[var(--color-border)] text-[12px]">{t("recordedEdit.retry")}</button>}
      {r && (
        <>
          <div className="flex items-center gap-2 text-[12px]">
            <span className="mono truncate flex-1" title={r.file}>{r.file}</span>
            <button onClick={() => a.patch({ own_ref: null })} className="px-1.5 rounded border border-[var(--color-border)] text-[11px] hover:border-[var(--color-warn)] hover:text-[var(--color-warn)]">{t("speech.ownRefClear")}</button>
          </div>
          <div className="space-y-1">
            <label htmlFor={dictationId} className="block text-[11px] text-[var(--color-muted)]">{t("speech.ownRefText")}</label>
            <div className="dictation-field">
              <textarea id={dictationId} ref={area} value={textareaText(r.text)} rows={2} onChange={(e) => a.patch({ own_ref: { ...r, text: e.target.value } })} className={`${field} resize-y`} />
              <FieldDictation inset area={area} value={r.text} targetKey={JSON.stringify([pid, block.id, r.file, r.whole])}
                onChange={text => a.patch({ own_ref: { ...r, text } })} />
            </div>
          </div>
          <label className="flex items-center gap-1.5 text-[11px]">
            <input type="checkbox" checked={r.whole} onChange={(e) => a.patch({ own_ref: { ...r, whole: e.target.checked } })} className="accent-[var(--color-accent)]" />{t("speech.ownRefWhole")} <Hint text={t("hint.ownRefWhole")} />
          </label>
        </>
      )}
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" onClick={() => input.current?.click()} disabled={!!a.recording} className="inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] hover:border-[var(--color-accent)] disabled:opacity-40">
          {busy ? <Loader2 size={12} className="animate-spin" /> : <Plus size={12} />}{t("speech.ownRefUpload")}
        </button>
        <label className="flex items-center gap-1.5 text-[11px]">
          <input type="checkbox" aria-describedby={dictationId + "-keep"} disabled={a.locked} checked={keep} onChange={(e) => setKeep(e.target.checked)} className="accent-[var(--color-accent)]" />{t("speech.ownRefKeep")} <Hint text={t("hint.ownRefKeepHint")} />
        </label>
        <label className="flex items-center gap-1.5 text-[11px]">
          <input type="checkbox" checked={whole} onChange={(e) => setWhole(e.target.checked)} className="accent-[var(--color-accent)]" />{t("speech.ownRefWhole")} <Hint text={t("hint.ownRefWhole")} />
        </label>
        <input ref={input} type="file" accept="audio/*,video/*" hidden onChange={(e) => { const f = e.target.files?.[0]; e.target.value = ""; if (f) void upload(f); }} />
      </div>
      <p id={dictationId + "-keep"} className="text-[12px] text-[var(--color-muted)]">{t(keep ? "r34row.take" : "r34row.sampleOnly")}</p>
      {error && <p role="alert" className="text-[11px] text-[var(--color-warn)] break-words">{error}</p>}
    </fieldset>
  );
}

/** A note on the words selected in the block's text, with a marker colour. */
function WordNoteField({ block, a, text }: { block: Block; a: BlockActions; text: React.RefObject<HTMLTextAreaElement | null> }) {
  const { t } = useTranslation();
  const [quote, setQuote] = useState("");
  const [note, setNote] = useState("");
  const [marker, setMarker] = useState<Marker | "">("");
  const take = () => { const el = text.current; if (el) setQuote(el.value.slice(el.selectionStart, el.selectionEnd).trim()); };
  const add = () => {
    if (!quote) return;
    a.patch({ word_notes: [...(block.word_notes ?? []), { quote, note: note.trim(), marker }] });
    setQuote("");
    setNote("");
    setMarker("");
  };
  const field = "bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]";
  return (
    <fieldset className="rounded-md border border-[var(--color-border)] px-2 py-1.5 space-y-1.5">
      <legend className="px-1 text-[11px] text-[var(--color-muted)]">{t("speech.wordNotes")} <Hint text={t("hint.wordNotes")} /></legend>
      <div className="flex flex-wrap items-center gap-1.5">
        <button onMouseDown={(e) => e.preventDefault()} onClick={take} className="px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] hover:border-[var(--color-accent)]">{t("speech.wordNoteTake")}</button>
        <input value={quote} onChange={(e) => setQuote(e.target.value)} placeholder={t("speech.wordNoteNone")} aria-label={t("speech.wordNoteQuote")} className={`${field} flex-1 min-w-40`} />
      </div>
      <div className="flex flex-wrap items-center gap-1.5">
        <input value={note} onChange={(e) => setNote(e.target.value)} placeholder={t("speech.wordNotePlaceholder")} aria-label={t("speech.wordNotes")} className={`${field} flex-1 min-w-40`} />
        <div role="radiogroup" aria-label={t("speech.wordNoteMarker")} className="flex items-center gap-1">
          <button role="radio" aria-checked={!marker} onClick={() => setMarker("")} className={`w-4 h-4 rounded-sm border ${!marker ? "border-[var(--color-text)]" : "border-[var(--color-border)]"}`} {...named(`${t("speech.wordNoteMarker")}: ${t("speech.markerNone")}`)} />
          {(Object.keys(MARKERS) as Marker[]).map((m) => (
            <button key={m} role="radio" aria-checked={marker === m} onClick={() => setMarker(m)} {...named(`${t("speech.wordNoteMarker")}: ${t(`speech.marker_${m}`)}`)}
              className={`w-4 h-4 rounded-sm border-2 ${marker === m ? "border-[var(--color-text)]" : "border-transparent"}`} style={{ background: MARKERS[m] }} />
          ))}
        </div>
        <button onClick={add} disabled={!quote} className="px-2 py-1 rounded-md bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[11px] font-semibold disabled:opacity-40">{t("speech.wordNoteAdd")}</button>
      </div>
    </fieldset>
  );
}
