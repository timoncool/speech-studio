import { useLayoutEffect, useRef, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import { useEngines } from "../../lib/engines";
import en from "../../locales/en.json";

type TagKey = keyof typeof en.tags;
/** Where a tag goes: at the start of the cursor's sentence, at the cursor glued to the word after it, or at the cursor. */
type TagPlace = "sentence" | "glued" | "inline";

const PAUSES = ["300ms", "500ms", "1s", "2s"].map((p) => ({ label: p, tag: `[pause ${p}]` }));
const RATES = [0.75, 0.9, 1, 1.1, 1.25];
const chip = "px-1.5 py-0.5 rounded border border-[var(--color-border)] text-[11px] text-[var(--color-text)] hover:border-[var(--color-accent)] hover:text-[var(--color-accent)]";
const rowLabel = "w-20 shrink-0 text-[10px] uppercase tracking-wide text-[var(--color-muted)]";

/** Where the sentence holding `cursor` starts: after the last sentence end or line break before it, its tags kept. */
function sentenceStart(value: string, cursor: number): number {
  let start = 0;
  for (const m of value.slice(0, cursor).matchAll(/[.!?…]+["»”)]*\s+|\n+/g)) start = (m.index ?? 0) + m[0].length;
  return start;
}

/** The block engine's expression tags by category: a click puts a tag at the text's cursor, a span tag wraps the
 * selection. Pauses and tempo work with every engine; a tempo over selected words holds for them only. */
export default function TagPalette({ engine, input, onChange }: {
  engine: string; input: RefObject<HTMLTextAreaElement | null>; onChange: (text: string) => void;
}) {
  const pending = useRef<{ value: string; caret: number } | null>(null);
  useLayoutEffect(() => {
    const edit = pending.current;
    if (!edit || !input.current || input.current.value !== edit.value) return;
    pending.current = null;
    input.current.focus({ preventScroll: true });
    input.current.setSelectionRange(edit.caret, edit.caret);
  });
  const insert = (value: string, caret: number) => {
    pending.current = { value, caret };
    onChange(value);
  };
  const onInsert = (tag: string, place: TagPlace) => {
    const el = input.current;
    if (!el || el.readOnly) return;
    const at = place === "sentence" ? sentenceStart(el.value, el.selectionStart) : el.selectionStart;
    const before = el.value.slice(0, at);
    const after = el.value.slice(at).trimStart();
    const gap = before && !/\s$/.test(before) ? " " : "";
    const prefix = before + gap + tag + (place === "inline" && after ? " " : "");
    insert(prefix + after, prefix.length);
  };
  const onWrap = (open: string, close: string) => {
    const el = input.current;
    if (!el || el.readOnly) return;
    const { value, selectionStart: from, selectionEnd: to } = el;
    const prefix = value.slice(0, from) + open + value.slice(from, to);
    insert(prefix + close + value.slice(to), prefix.length + (from === to ? 0 : close.length));
  };
  const onRate = (tag: string) => {
    const el = input.current;
    if (el && el.selectionEnd > el.selectionStart && tag !== "[rate:1]") onWrap(tag, "[rate:1]");
    else onInsert(tag, "inline");
  };
  const { t, i18n } = useTranslation();
  const caps = useEngines()?.find((e) => e.id === engine);
  const label = (k: string) => (k in en.tags ? t(`tags.${k as TagKey}`) : k);
  const tag = (category: string, value: string) => (caps?.tag_format ?? "").replace("{category}", category).replace("{value}", value);
  const place = (category: string, value: string): TagPlace =>
    caps?.sentence_tags.includes(category) || caps?.sentence_tags.includes(value) ? "sentence" : caps?.glued_tags.includes(category) ? "glued" : "inline";
  return (
    <div className="space-y-1.5">
      {caps && caps.tags.length === 0 && <p className="text-[11px] text-[var(--color-muted)]">{t(caps.id.startsWith("qwen3-tts") ? "tags.qwen" : "tags.none", { engine: caps.name })}</p>}
      {caps?.tags.map(([category, values]) => (
        <div key={category} className="flex flex-wrap items-center gap-1">
          <span className={rowLabel}>{label(category)}</span>
          {values.map((v) => category === "scope"
            ? <button key={v} type="button" onClick={() => onWrap(`<${v}>`, `</${v}>`)} title={`<${v}>…</${v}>`} className={chip + " mono"}>{label(v)}</button>
            : <button key={v} type="button" onClick={() => onInsert(tag(category, v), place(category, v))} title={tag(category, v)} className={chip}>{label(v)}</button>)}
        </div>
      ))}
      <div className="flex flex-wrap items-center gap-1 pt-1 border-t border-[var(--color-border)]">
        <span className={rowLabel}>{t("tags.pause")}</span>
        {PAUSES.map((p) => <button key={p.tag} type="button" onClick={() => onInsert(p.tag, "inline")} title={p.tag} className={chip + " mono"}>{p.label}</button>)}
      </div>
      <div className="flex flex-wrap items-center gap-1">
        <span className={rowLabel}>{t("tags.rate")}</span>
        {RATES.map((rate) => {
          const token = `[rate:${rate}]`;
          return <button key={rate} type="button" onClick={() => onRate(token)} title={token} className={chip + " mono"}>×{rate.toLocaleString(i18n.language)}</button>;
        })}
      </div>
      {engine === "drama3" && <p className="text-[10px] text-[var(--color-warn)]">{t("tags.dramaRussian")}</p>}
      <p className="text-[10px] text-[var(--color-muted)]">{engine === "drama3" ? t("tags.legendDrama") : caps?.glued_tags.length ? t("tags.legend") : t("tags.legendPlain")} {t("tags.universal")}</p>
    </div>
  );
}
