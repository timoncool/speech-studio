import { useLayoutEffect, useRef, useState, type RefObject } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import { useEscapeLayer } from "../../lib/escape";
import { useEngines } from "../../lib/engines";
import { activeTake, sameRecording, sourceOffsets, type Block } from "../../lib/speech";
import BlockVoiceFx from "./BlockVoiceFx";
import FieldDictation from "../FieldDictation";
import TagPalette, { type TagPlace } from "./TagPalette";

type Props = {
  pid: string;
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
  for (const m of value.slice(0, cursor).matchAll(/[.!?…]+["»”)]*\s+|\n+/g)) start = m.index + m[0].length;
  return start;
}

function visible(value: string) {
  return value.replace(/\r\n?/g, "\n");
}

export default function DeliveryDialog({ pid, block, engine, voice, lang, index, initial, dialog, patch, close }: Props) {
  const { t } = useTranslation();
  const caps = useEngines()?.find(item => item.id === engine);
  const area = useRef<HTMLTextAreaElement>(null);
  const [base] = useState(() => ({
    pid, engine, voice, lang, block: structuredClone(block),
    text: visible(block.text) === initial.value ? block.text : initial.value,
  }));
  const [text, setText] = useState(base.text);
  const [direction, setDirection] = useState(base.block.direction);
  const [pause, setPause] = useState(base.block.pause_ms);
  const [fx, setFx] = useState(base.block.fx ?? "");
  const [conflict, setConflict] = useState(false);
  const before = base.block;
  const take = activeTake(before);
  if (!conflict && (pid !== base.pid || engine !== base.engine || voice !== base.voice || lang !== base.lang
    || block.id !== before.id || block.review === "approved" || block.review !== before.review
    || block.approved_take !== before.approved_take || block.approved_take_inferred !== before.approved_take_inferred
    || block.pinned !== before.pinned || block.active !== before.active
    || (block.active != null && !sameRecording(take, activeTake(block)))
    || block.text !== before.text || block.direction !== before.direction || block.pause_ms !== before.pause_ms
    || block.fx !== before.fx || block.speaker !== before.speaker
    || JSON.stringify(block.own_ref) !== JSON.stringify(before.own_ref))) setConflict(true);

  const dismiss = () => {
    dialog.current!.close();
    close();
  };
  useEscapeLayer(dismiss);
  useLayoutEffect(() => {
    const modal = dialog.current!;
    modal.showModal();
    area.current!.focus();
    area.current!.setSelectionRange(initial.from, initial.to);
    return () => modal.close();
  }, [dialog, initial]);

  const pending = useRef<[number, number] | null>(null);
  useLayoutEffect(() => {
    if (!pending.current) return;
    const [start, end] = pending.current;
    area.current!.focus();
    area.current!.setSelectionRange(visible(text.slice(0, start)).length, visible(text.slice(0, end)).length);
    pending.current = null;
  }, [text]);

  const selection = () => {
    const el = area.current!;
    return sourceOffsets(text, el.value, el.selectionStart, el.selectionEnd);
  };
  const insert = (tag: string, place: TagPlace) => {
    const [from, to] = selection();
    const at = place === "sentence" ? sentenceStart(text, from) : from;
    const left = text.slice(0, at);
    const right = text.slice(at);
    const prefix = left && !/\s$/.test(left) && !left.endsWith(">") ? " " : "";
    const suffix = place === "inline" && right && !/^\s/.test(right) ? " " : "";
    const addition = prefix + tag + suffix;
    pending.current = [from + addition.length, to + addition.length];
    setText(left + addition + right);
  };
  const wrap = (opening: string, closing: string) => {
    const [from, to] = selection();
    pending.current = [from + opening.length, to + opening.length];
    setText(text.slice(0, from) + opening + text.slice(from, to) + closing + text.slice(to));
  };
  const rate = (tag: string) => {
    const [from, to] = selection();
    if (from === to) return insert(tag, "inline");
    // Rate tags switch state rather than nesting. Resume the tempo that was in force at the right edge.
    const rates = text.slice(0, to).match(/\[\s*rate\s*:\s*\d+(?:[.,]\d+)?\s*\]/gi);
    wrap(tag, rates?.at(-1) ?? "[rate:1]");
  };

  const change: Partial<Block> = {};
  if (visible(text) !== initial.value) change.text = text;
  if (direction !== before.direction) change.direction = direction;
  if (pause !== before.pause_ms) change.pause_ms = pause;
  if (fx !== (before.fx ?? "")) change.fx = fx;
  const apply = () => {
    if (conflict) return;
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
          <label className="block">{t("speech.blockText", { n: index + 1 })}
            <textarea ref={area} rows={4} value={visible(text)} onChange={e => setText(e.target.value)} className={field} />
          </label>
          <FieldDictation area={area} value={text} onChange={setText} targetKey={JSON.stringify([pid, block.id])} disabled={conflict} />
          <label className="block">{t("speech.direction")}
            <input value={direction} aria-label={t("speech.direction")} placeholder={t("speech.directionHint")}
              onChange={e => setDirection(e.target.value)} className={field} />
          </label>
          {caps && (!caps.direction || presetOnly) && <p className="text-[var(--color-warn)]">
            {t(!caps.direction ? "speech.directionIgnored" : "speech.directionPresetsOnly", { engine: caps.name })}
          </p>}
          <h3 className="font-semibold">{t("speech.tagsTitle")}</h3>
          <TagPalette engine={engine} onInsert={insert} onWrap={wrap} onRate={rate} />
          <p className="text-[var(--color-muted)]">{t("speech.deliveryNeedsRender")}</p>
          <label className="block border-t border-[var(--color-border)] pt-2">{t("speech.pauseAfter")}
            <input type="number" step={50} min={-2000} max={10000} value={pause ?? ""} placeholder={t("speech.pauseAuto")}
              onChange={e => setPause(e.target.value === "" ? null : Math.max(-2000, Math.min(10000, Number(e.target.value))))}
              className={field} />
            <span className="text-[var(--color-muted)]">{t("hint.pauseAfter")}</span>
          </label>
          <h3 className="font-semibold">{t("speech.deliveryPlaybackOnly")}</h3>
          <BlockVoiceFx value={fx} onChange={setFx} />
        </div>
        <footer className="flex shrink-0 flex-wrap justify-end gap-2 border-t border-[var(--color-border)] p-3">
          {conflict && <p role="alert" className="w-full text-[var(--color-warn)]">{t("speech.deliveryConflict")}</p>}
          <button type="button" aria-label={t("common.cancel")} className={button} onClick={dismiss}>{t("common.cancel")}</button>
          <button type="button" className={button} disabled={conflict} onClick={apply}>{t("speech.deliveryApply")}</button>
        </footer>
      </div>
    </dialog>, document.body,
  );
}
