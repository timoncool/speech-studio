import { useId, useCallback, useContext, useLayoutEffect, useRef, useState, type RefObject } from "react";
import ReadingEditor from "../performance/ReadingEditor";
import { ActingContext, type ActingEditor } from "../../lib/performance/editor";
import type { ReadingSession } from "../../lib/performance/readingEditor";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import { useEscapeLayer } from "../../lib/escape";
import ActingHelp from "../performance/ActingHelp";
import { useEngines } from "../../lib/engines";
import { activeTake, reviewableTake, sameRecording, type Block } from "../../lib/speech";
import { pronunciationLease } from "../../lib/performance/transport";
import type { AuditionProps } from "../../lib/stressAudition";
import StressAudition from "./StressAudition";
import { editTextareaSource, pendingTextareaSource, textareaSourceRange, textareaText } from "../../lib/textareaSource";
import { checkBoundaries } from "../../lib/performance/ranges";
import IpaDeliveryPreview from "./IpaDeliveryPreview";
import IpaAnnotationsPanel from "./IpaAnnotationsPanel";
import { ipaSelection } from "../../lib/ipaAnnotations";
import BlockVoiceFx from "./BlockVoiceFx";
import FieldDictation from "../FieldDictation";
import TagPalette, { type TagPlace } from "./TagPalette";

export type StressEditor = Pick<AuditionProps, "installed" | "reload">;

type Props = {
  stressEditor?: StressEditor;
  pid: string;
  locked?: boolean;
  block: Block;
  engine: string;
  voice: string | null;
  lang: string;
  index: number;
  initial: { value: string; from: number; to: number };
  dialog: RefObject<HTMLDialogElement | null>;
  patch: (change: Partial<Block>) => void;
  close: () => void;
};

const field = "mt-1 block w-full rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] px-2 py-1";
const button = "rounded-md border border-[var(--color-border)] px-3 py-1.5 hover:border-[var(--color-accent)] disabled:opacity-40";

function sentenceStart(value: string, cursor: number) {
  let start = 0;
  for (const m of value.slice(0, cursor).matchAll(/[.!?…]+["»”)]*\s+|[\r\n]+/g)) start = m.index + m[0].length;
  return start;
}

export default function DeliveryDialog({ pid, block, engine, voice, lang, index, initial, dialog, locked, patch, close, stressEditor }: Props) {
  const { t } = useTranslation();
  const caps = useEngines()?.find(item => item.id === engine);
  const area = useRef<HTMLTextAreaElement>(null);
  const dictationId = useId();
  const context: (ActingEditor & { reading?: ReadingSession }) | null = useContext(ActingContext);
  const session = context?.pid === pid ? context.reading : undefined;
  const target = session?.targets.get(block.id);
  const [mode, setMode] = useState<"initial" | "reading" | "delivery">("initial");
  const reading = mode === "reading";
  const [saving, setSaving] = useState(false);
  const [base] = useState(() => ({
    pid, engine, voice, lang, block: structuredClone(block),
    text: pendingTextareaSource(block.text, initial.value),
  }));
  const [text, setText] = useState(base.text === null ? initial.value : base.text);
  const [direction, setDirection] = useState(base.block.direction);
  const [pause, setPause] = useState(base.block.pause_ms);
  const [fx, setFx] = useState(base.block.fx ?? "");
  const [conflict, setConflict] = useState(base.text === null);
  const [selectionError, setSelectionError] = useState(false);
  const before = base.block;
  const protectedSource = !!locked || block.review === "approved" || block.pinned != null || block.approved_take != null
    || block.hidden || activeTake(block)?.source === "own";
  const blocked = conflict || protectedSource;
  const [cursor, setCursor] = useState(initial);
  const author = context?.pid === pid && context.ipa && !block.hidden && pid === base.pid && block.id === before.id && block.text === before.text
    ? context : null;
  // Discovery briefly drops the context while installing a dictionary revision. Keep the draft owner mounted.
  const [lastAuthor, setLastAuthor] = useState(author);
  if (author && author !== lastAuthor) setLastAuthor(author);
  const binding = author ?? lastAuthor;
  const exact = text === before.text && cursor.value === textareaText(text);
  let focus = null;
  if (exact && cursor.from !== cursor.to) {
    try {
      focus = ipaSelection(text, cursor.value, cursor.from, cursor.to);
    } catch (error) {
      if (!(error instanceof RangeError)) throw error;
      // A partial grapheme is not an occurrence; the panel asks for a new selection.
    }
  }
  const take = activeTake(before);
  if (!conflict && (pid !== base.pid || engine !== base.engine || voice !== base.voice || lang !== base.lang
    || block.id !== before.id || block.review === "approved" || block.review !== before.review
    || block.approved_take !== before.approved_take || block.approved_take_inferred !== before.approved_take_inferred
    || block.pinned !== before.pinned || block.active !== before.active
    || (block.active != null && !sameRecording(take, activeTake(block)))
    || block.text !== before.text || block.direction !== before.direction || block.pause_ms !== before.pause_ms
    || block.fx !== before.fx || block.speaker !== before.speaker
    || JSON.stringify(block.own_ref) !== JSON.stringify(before.own_ref))) setConflict(true);

  const [trial, setTrial] = useState<{ id: symbol; lease: NonNullable<ReturnType<typeof pronunciationLease>>;
    installed: StressEditor["installed"]; chapter: string }>();
  const activeTrial = useRef<symbol | null>(null);
  const cancelTrial = useRef<(() => void) | null>(null);
  const endTrial = () => {
    cancelTrial.current?.();
    activeTrial.current = null;
    setTrial(undefined);
  };
  const dismiss = () => {
    if (saving) return;
    endTrial();
    dialog.current!.close();
    close();
  };
  useEscapeLayer(dismiss);
  useLayoutEffect(() => {
    const modal = dialog.current!;
    modal.showModal();
    area.current?.focus();
    area.current?.setSelectionRange(initial.from, initial.to);
    return () => modal.close();
  }, [dialog, initial.from, initial.to]);
  useLayoutEffect(() => {
    if (mode === "delivery" && area.current && document.activeElement !== area.current) {
      area.current.focus();
      area.current.setSelectionRange(cursor.from, cursor.to);
    }
  }, [mode, cursor.from, cursor.to]);

  const pending = useRef<[number, number] | null>(null);
  useLayoutEffect(() => {
    if (!pending.current || !area.current) return;
    const [start, end] = pending.current;
    area.current!.focus();
    area.current!.setSelectionRange(textareaText(text.slice(0, start)).length, textareaText(text.slice(0, end)).length);
    pending.current = null;
  }, [text]);

  const selection = (place?: TagPlace) => {
    const el = area.current;
    if (blocked || reading || !el || !dialog.current?.contains(el) || el.readOnly || el.disabled) return null;
    if (el.hidden) {
      el.hidden = false;
      el.focus();
      return null;
    }
    for (let node: HTMLElement | null = el; node; node = node.parentElement) {
      const style = getComputedStyle(node);
      if (node.matches("[hidden], [inert], [aria-hidden=true], details:not([open])") ||
          style.display === "none" || style.visibility === "hidden") {
        setSelectionError(true);
        return null;
      }
    }
    try {
      const [from, to] = textareaSourceRange(text, el.value, el.selectionStart, el.selectionEnd);
      checkBoundaries(text, from, to);
      const at = place === "sentence" ? sentenceStart(text, from) : from;
      if (at !== from) checkBoundaries(text, at, at);
      setSelectionError(false);
      return { from, to, at };
    } catch (error) {
      if (!(error instanceof RangeError)) throw error;
      if (error.message === "stale_source") setConflict(true);
      else setSelectionError(true);
      return null;
    }
  };
  const insert = (tag: string, place: TagPlace) => {
    const range = selection(place);
    if (!range) return;
    const { from, to, at } = range;
    const left = text.slice(0, at);
    const right = text.slice(at);
    const prefix = left && !/\s$/.test(left) && !left.endsWith(">") ? " " : "";
    const suffix = place === "inline" && right && !/^\s/.test(right) ? " " : "";
    const addition = prefix + tag + suffix;
    pending.current = [from + addition.length, to + addition.length];
    setText(left + addition + right);
  };
  const wrap = (opening: string, closing: string) => {
    const range = selection();
    if (!range) return;
    const { from, to } = range;
    pending.current = [from + opening.length, to + opening.length];
    setText(text.slice(0, from) + opening + text.slice(from, to) + closing + text.slice(to));
  };
  const rate = (tag: string) => {
    const range = selection();
    if (!range) return;
    const { from, to } = range;
    if (from === to) return insert(tag, "inline");
    // Rate tags switch state rather than nesting. Resume the tempo that was in force at the right edge.
    const rates = text.slice(0, to).match(/\[\s*rate\s*:\s*\d+(?:[.,]\d+)?\s*\]/gi);
    wrap(tag, rates?.at(-1) ?? "[rate:1]");
  };

  const change: Partial<Block> = {};
  if (textareaText(text) !== initial.value) change.text = text;
  if (direction !== before.direction) change.direction = direction;
  if (pause !== before.pause_ms) change.pause_ms = pause;
  if (fx !== (before.fx ?? "")) change.fx = fx;
  const validTrial = useCallback(() => {
    if (!trial || activeTrial.current !== trial.id || !dialog.current?.open || pronunciationLease() !== trial.lease
      || !trial.installed.current() || trial.lease.project !== trial.installed.project
      || trial.lease.revision !== trial.installed.revision) return false;
    const live = trial.lease.project.chapters.flatMap(c => c.blocks.filter(b => b.id === before.id));
    const recording = reviewableTake(block);
    return live.length === 1 && live[0] === block && block.text === before.text && block.review === before.review
      && !block.hidden && block.pinned == null && block.approved_take == null && recording?.source !== "own"
      && sameRecording(recording, take) && recording?.seed === take?.seed
      && block.seed_override === before.seed_override && JSON.stringify(block.params) === JSON.stringify(before.params);
  }, [trial, dialog, before, block, take]);
  const lease = stressEditor && pronunciationLease();
  const installed = stressEditor?.installed;
  const chapters = lease?.project.chapters.filter(c => c.blocks.some(b => b.id === block.id));
  const chapter = chapters?.length === 1 ? chapters[0] : undefined;
  const matches = chapter?.blocks.filter(b => b.id === block.id);
  const clean = exact && !Object.keys(change).length && !reading && !saving;
  const unavailable = caps?.unavailable && take?.engine?.split(":")[0] === engine
    && !(take.source === "stress" && take.engine === "drama3");
  const eligible = !blocked && !unavailable && clean && installed && lease?.stress && lease.pid === pid
    && context?.pid === pid && context.revision === lease.revision && context.scopes.has(block.id)
    && installed.project === lease.project && installed.revision === lease.revision && installed.current()
    && matches?.length === 1 && matches[0] === block && sameRecording(reviewableTake(block), take)
    && take?.seed === reviewableTake(block)?.seed && block.seed_override === before.seed_override
    && JSON.stringify(block.params) === JSON.stringify(before.params);
  if (trial && (!eligible || trial.lease !== lease || trial.chapter !== chapter?.id || trial.installed !== installed)) setTrial(undefined);
  const apply = () => {
    if (blocked || reading || saving || trial || !dialog.current?.open) return;
    if (Object.keys(change).length) patch(change);
    dismiss();
  };
  const presetOnly = caps?.direction_presets_only && (block.own_ref || !caps.presets.some(preset => preset.id === voice));

  return createPortal(
    <dialog ref={dialog} aria-label={t("speech.deliveryTitle")} onCancel={e => { e.preventDefault(); dismiss(); }}
      onKeyDown={e => e.stopPropagation()}
      className="fixed inset-0 m-auto max-h-[94%] w-[36rem] max-w-[96%] rounded-xl border border-[var(--color-border)] bg-[var(--color-overlay)] text-[12px] text-[var(--color-text)] backdrop:bg-[var(--scrim)]">
      <div className="flex max-h-[inherit] flex-col wrap-anywhere">
        <header className="flex items-center justify-between gap-2 border-b border-[var(--color-border)] px-3 py-2">
          <h2 className="font-semibold">{t("speech.deliveryTitle")}</h2>
          <button type="button" aria-label={t("a11y.close")} onClick={dismiss} className="p-2"><X size={16} /></button>
        </header>
        <div className="min-h-0 space-y-3 overflow-y-auto p-3">
          <ActingHelp speaker={block.speaker} blockId={block.id} />
          {(target || mode !== "initial") && <button type="button" className={button} disabled={saving || (!reading && !target)}
            onClick={() => setMode(reading ? "delivery" : "reading")}>
            {t(reading ? "speech.deliveryTitle" : "readingMode.open")}
          </button>}
          {mode !== "initial" && <ReadingEditor bid={before.id} source={before.text} context={context} session={session}
            target={target} visible={reading} saving={saving} setSaving={setSaving}
            blocked={blocked || text !== before.text
              || JSON.stringify(block.params) !== JSON.stringify(before.params) || block.seed_override !== before.seed_override} />}
          <div hidden={reading} className="space-y-3">
          <div className="space-y-1">
            <label htmlFor={dictationId} className="block">{t("speech.blockText", { n: index + 1 })}</label>
            <div className="dictation-field">
              <textarea id={dictationId} ref={area} rows={4} readOnly={blocked} value={textareaText(text)} onSelect={e => {
                const el = e.currentTarget;
                setCursor({ value: el.value, from: el.selectionStart, to: el.selectionEnd });
              }} onChange={e => {
                setSelectionError(false);
                setText(editTextareaSource(text, e.target.value, e.target.selectionStart));
              }} className={field} />
              <FieldDictation inset area={area} value={text} onChange={setText} targetKey={JSON.stringify([pid, block.id])} disabled={blocked || reading} />
            </div>
          </div>
          {selectionError && <p role="alert" className="text-[var(--color-warn)]">{t("speech.wordNoteNone")}</p>}
          {caps?.unavailable && <p role="status" className="text-[var(--color-warn)]">
            {t("uxdelivery.unavailable", { engine: caps.name })} {caps.unavailable}
          </p>}
          <div data-person-only="" data-mcp-secret="" className="space-y-2 rounded-md border border-[var(--color-border)] p-2">
            <button type="button" className={button} disabled={!eligible} aria-expanded={!!trial}
              onClick={() => {
                if (trial) return endTrial();
                if (!eligible || !lease || !installed || !chapter || pronunciationLease() !== lease) return;
                const id = Symbol();
                activeTrial.current = id;
                setTrial({ id, lease, installed, chapter: chapter.id });
              }}>{t("stressPanel.open")}</button>
            {!eligible && !unavailable && <p className="text-[var(--color-muted)]">{t(blocked ? "stressPanel.locked"
              : !clean ? "stressPanel.save" : "stressPanel.requires")}</p>}
            {eligible && trial && chapter && installed && stressEditor && trial.lease.stress &&
              <StressAudition pid={pid} chapter={chapter.id} bid={block.id} installed={installed}
                request={trial.lease.stress} focus={focus} valid={validTrial} cancelRef={cancelTrial}
                reload={() => {
                  if (!validTrial()) return;
                  activeTrial.current = null;
                  stressEditor.reload();
                  dismiss();
                }} />}
          </div>
          {binding?.ipa && <div hidden={!author || text !== before.text}>
            <h3>{t("fk051.source")}</h3>
            <p className="text-[var(--color-muted)]">{t("uxdelivery.dictionary")}</p>
            <IpaAnnotationsPanel target={{ pid: base.pid, block_id: before.id, text: before.text, rev: binding.revision, lang: base.lang }}
              selection={focus} request={binding.ipa} suggest={author?.suggest}
              readOnly={blocked || !author || reading || text !== before.text}
              onChanged={() => area.current?.focus()} />
          </div>}
          <fieldset disabled={blocked || reading} className="space-y-3">
          {!blocked && !reading && <IpaDeliveryPreview key={text} text={text} area={area} onPronounce={setText} />}
          <label className="block">{t("speech.direction")}
            <input value={direction} aria-label={t("speech.direction")} placeholder={t("speech.directionHint")}
              onChange={e => setDirection(e.target.value)} className={field} />
          </label>
          {caps && (!caps.direction || presetOnly) && <p className="text-[var(--color-warn)]">
            {t(!caps.direction ? "speech.directionIgnored" : "speech.directionPresetsOnly", { engine: caps.name })}
          </p>}
          <h3 className="font-semibold">{t("speech.tagsTitle")}</h3>
          {!reading && !blocked && <TagPalette engine={engine} onInsert={insert} onWrap={wrap} onRate={rate} />}
          <p className="text-[var(--color-muted)]">{t("speech.deliveryNeedsRender")}</p>
          <label className="block border-t border-[var(--color-border)] pt-2">{t("speech.pauseAfter")}
            <input type="number" step={50} min={-2000} max={10000} value={pause ?? ""} placeholder={t("speech.pauseAuto")}
              onChange={e => setPause(e.target.value === "" ? null : Math.max(-2000, Math.min(10000, Number(e.target.value))))}
              className={field} />
            <span className="text-[var(--color-muted)]">{t("hint.pauseAfter")}</span>
          </label>
          <h3 className="font-semibold">{t("speech.deliveryPlaybackOnly")}</h3>
          <BlockVoiceFx value={fx} onChange={setFx} />
          </fieldset>
          </div>
        </div>
        <footer className="flex shrink-0 flex-wrap justify-end gap-2 border-t border-[var(--color-border)] p-3">
          {conflict && <p role="alert" className="w-full text-[var(--color-warn)]">{t("speech.deliveryConflict")}</p>}
          <button type="button" aria-label={t("common.cancel")} className={button} onClick={dismiss}>{t("common.cancel")}</button>
          {!reading && <button type="button" className={button} disabled={blocked || !!trial} onClick={apply}>{t("speech.deliveryApply")}</button>}
        </footer>
      </div>
    </dialog>, document.body,
  );
}
