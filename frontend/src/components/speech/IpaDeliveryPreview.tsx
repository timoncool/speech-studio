import { Fragment, useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import { textareaText } from "../../lib/textareaSource";
import { insertReadingRange, readingSelection } from "../../lib/performance/readingRanges";
import { toSelection, type Focus } from "../../lib/performance/ranges";

type Props = { text: string; area: RefObject<HTMLTextAreaElement | null>; onPronounce: (draft: string) => void };
type Pronunciation = Focus & { ipa: string; say: string };

export default function IpaDeliveryPreview({ text, area, onPronounce }: Props) {
  const { t } = useTranslation();
  const [ipa, setIpa] = useState("");
  const [readings, setReadings] = useState<Pronunciation[]>([]);
  const [error, setError] = useState("");

  const preview = () => {
    const el = area.current!;
    try {
      const focus = readingSelection(text, el.value, el.selectionStart, el.selectionEnd);
      const [start, end] = toSelection(text, focus);
      const prefix = text.slice(0, start);
      // Include one adjacent unit on each side to catch a split emphasis delimiter.
      const touchesEmphasis = text.slice(Math.max(0, start - 1), end + 1).includes("**");
      if (touchesEmphasis || /[<>[\]【】]/.test(focus.expected)
        || /<[^>]*$|\[[^\]]*$|【[^】]*$|<(sub|say-as)\b(?:(?!<\/\1>).)*$/is.test(prefix)) {
        setError(t("speech.wordNoteNone"));
        return;
      }
      setReadings(insertReadingRange(text, readings, { ...focus, ipa: ipa.trim(), say: "" }));
      setError("");
      setIpa("");
    } catch (cause) {
      if (!(cause instanceof RangeError)) throw cause;
      setError(cause.message === "stale_source" ? t("speech.deliveryConflict") : t("speech.wordNoteNone"));
    }
  };

  const spans = readings.map(reading => ({ ...reading, range: toSelection(text, reading) }));
  const pronounce = () => {
    const el = area.current!;
    let draft = text;
    // Engines accept SSML substitutions, not raw IPA. Keep private hints out of block text.
    for (const { range: [start, end], expected, say } of spans.slice().reverse()) {
      draft = text.slice(0, start) + `<sub alias="${say.trim()}">${expected}</sub>` + draft.slice(end);
    }
    if (el.value !== textareaText(text)) {
      setError(t("speech.deliveryConflict"));
      return;
    }
    onPronounce(draft);
  };
  return (
    <section aria-label={t("voice.preview")} className="space-y-1">
      <p className="text-[var(--color-muted)]">{t("uxdelivery.draft")}</p>
      <div className="flex items-end gap-2">
        <label className="min-w-0 flex-1">{t("dict.sayPhonemes")}
          <input aria-label={t("dict.sayPhonemes")} value={ipa} onChange={e => setIpa(e.target.value)}
            data-mcp-pronunciation="hint" spellCheck={false}
            className="mt-1 block w-full rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] px-2 py-1" />
        </label>
        <button type="button" disabled={!ipa.trim()} onClick={preview}
          className="rounded-md border border-[var(--color-border)] px-3 py-1.5 hover:border-[var(--color-accent)] disabled:opacity-40">
          {t("voice.preview")}
        </button>
      </div>
      {error && <p role="alert" className="text-[var(--color-warn)]">{error}</p>}
      {spans.length > 0 && <output className="block whitespace-pre-wrap leading-loose">
        {spans.map(({ from, expected, ipa, range }, index) => (
          <Fragment key={from}>
            {text.slice(index ? spans[index - 1].range[1] : 0, range[0])}
            <ruby>{expected}<rt>{ipa}</rt></ruby>
          </Fragment>
        ))}
        {text.slice(spans[spans.length - 1].range[1])}
      </output>}
      {spans.map(({ from, expected, say, ipa }) => (
        <div key={from} className="flex items-end gap-2">
          <label className="min-w-0 flex-1">
            {expected} <span data-mcp-pronunciation="hint">{ipa}</span> · {t("dict.say")}
            <input aria-label={t("dict.say")} value={say}
              onChange={e => setReadings(readings.map(item => item.from === from ? { ...item, say: e.target.value } : item))}
              className="mt-1 block w-full rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] px-2 py-1" />
          </label>
          <button type="button" className="rounded-md border border-[var(--color-border)] px-3 py-1.5 hover:border-[var(--color-accent)]"
            onClick={() => {
              setReadings(readings.filter(item => item.from !== from));
              setError("");
            }}>
            {t("dict.remove")}
          </button>
        </div>
      ))}
      {spans.length > 0 && <button type="button" onClick={pronounce}
        disabled={spans.some(({ say }) => !say.trim() || say.includes("**") || /["'<>[\]【】\p{Cc}\p{Surrogate}]/u.test(say))}
        className="rounded-md border border-[var(--color-border)] px-3 py-1.5 hover:border-[var(--color-accent)] disabled:opacity-40">
        {t("dict.add")}
      </button>}
    </section>
  );
}
