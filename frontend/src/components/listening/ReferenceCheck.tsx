import { useRef, useState } from "react";
import FieldDictation from "../FieldDictation";
import { useTranslation } from "react-i18next";
import { FileCheck2, Loader2, TextCursorInput, X } from "lucide-react";
import { listenApi, type ListenLine, type ReferenceCheck as Check } from "../../lib/listen";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { Tip } from "../Hint";

/** The recording against the text it should say: missed, extra and replaced words, and the word error rate; or the text
 * itself laid over the recording, each word at the time it was heard (forced alignment). */
type Props = { pid: string; reference: string; onReference: (text: string) => void; onAlign: (lines: ListenLine[]) => void; onClose: () => void };

export default function ReferenceCheck(props: Props) {
  return <ReferenceDialog key={JSON.stringify([props.pid, props.reference])} {...props} />;
}

function ReferenceDialog({ pid, reference, onReference, onAlign, onClose }: Props) {
  const { t, i18n } = useTranslation();
  useEscapeLayer(onClose);
  const [text, setText] = useState(reference);
  const area = useRef<HTMLTextAreaElement>(null);
  const [result, setResult] = useState<Check | null>(null);
  const [preview, setPreview] = useState<ListenLine[]>();
  const serial = useRef(0);
  const [busy, setBusy] = useState<"compare" | "align" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const change = (value: string) => {
    serial.current++;
    setText(value);
    setBusy(null);
    setResult(null);
    setPreview(undefined);
    setError(null);
  };
  const calculate = async (action: "compare" | "align") => {
    const ticket = ++serial.current;
    setBusy(action);
    setPreview(undefined);
    if (action === "compare") setResult(null);
    setError(null);
    try {
      if (action === "compare") {
        const check = await listenApi.check(pid, text);
        if (ticket === serial.current) setResult(check);
      } else {
        const { lines } = await listenApi.aligned(pid, text);
        if (!lines.length) throw new Error(t("idea07.invalid"));
        if (ticket === serial.current) setPreview(lines);
      }
    } catch (e) {
      if (ticket === serial.current) setError(errorText(e));
    } finally {
      if (ticket === serial.current) setBusy(null);
    }
  };
  const number = new Intl.NumberFormat(i18n.language, { minimumFractionDigits: 3 });
  const counts = result ? { deleted: 0, inserted: 0, substituted: 0, ...Object.fromEntries(["deleted", "inserted", "substituted"].map((k) => [k, result.ops.filter((o) => o.op === k).length])) } : null;
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={onClose}>
      <div role="dialog" aria-modal="true" aria-labelledby="rc-title" className="w-[min(94vw,760px)] max-h-[90vh] overflow-auto flex flex-col rounded-xl glass-panel anim-pop p-5 gap-3" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-center justify-between">
          <h2 id="rc-title" className="font-semibold flex items-center gap-2"><FileCheck2 size={16} className="text-[var(--color-accent)]" />{t("listen.checkTitle")}</h2>
          <button onClick={onClose} className="text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={16} /></button>
        </div>
        <p className="text-[12px] text-[var(--color-muted)] leading-relaxed">{t("listen.checkHint")}</p>
        <div className="dictation-field">
        <textarea ref={area} value={text} onChange={(e) => change(e.target.value)} rows={6} placeholder={t("listen.referencePlaceholder")} aria-label={t("listen.reference")}
          className="w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1.5 text-[13px] leading-relaxed focus:border-[var(--color-accent)] focus:outline-none resize-y" />
          <FieldDictation inset area={area} value={text} onChange={change} targetKey={pid} disabled={!!busy} />
        </div>
        <div className="flex flex-wrap items-center gap-3">
          <button onClick={() => void calculate("compare")} disabled={!!busy || !text.trim()} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
            {busy === "compare" && <Loader2 size={14} className="animate-spin" />}{t("listen.compare")}
          </button>
          <button onClick={() => void calculate("align")} disabled={!!busy || !text.trim()} className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg border border-[var(--color-border)] text-[13px] hover:border-[var(--color-accent)] disabled:opacity-40">
            {busy === "align" ? <Loader2 size={14} className="animate-spin" /> : <TextCursorInput size={14} />}{t("uxreference.preview")}
          </button>
          {result && counts && (
            <span className="text-[12px] tabnum">
              {t("listen.checkSummary", { wer: Math.round(result.wer * 100), words: result.words, missed: counts.deleted, extra: counts.inserted, replaced: counts.substituted })}
            </span>
          )}
        </div>
        {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
        {result && (
          <div className="flex-1 min-h-24 overflow-auto rounded-md bg-[var(--color-surface-2)] border border-[var(--color-border)] p-3 text-[14px] leading-loose">
            {result.ops.map((o, i) => {
              if (o.op === "same") return <span key={i}>{o.expected} </span>;
              if (o.op === "deleted") return <span key={i} className="px-0.5 rounded bg-[color-mix(in_oklab,var(--color-warn)_25%,transparent)] line-through" title={t("listen.opMissed")}>{o.expected}</span>;
              if (o.op === "inserted") return <span key={i} className="px-0.5 rounded underline decoration-wavy decoration-[var(--color-warn)] text-[var(--color-muted)]" title={t("listen.opExtra")}>{o.heard}</span>;
              return <span key={i} className="px-0.5 rounded bg-[color-mix(in_oklab,var(--color-accent)_20%,transparent)]" title={t("listen.opReplaced", { heard: o.heard })}>{o.expected}<span className="text-[var(--color-muted)]"> → {o.heard}</span></span>;
            }).reduce<React.ReactNode[]>((acc, el, i) => (i ? [...acc, " ", el] : [el]), [])}
          </div>
        )}
        {preview && <>
          <ol tabIndex={0} aria-label={t("uxreference.preview")} className="min-h-24 overflow-auto text-[13px] space-y-2 break-words">
            {preview.map(line => <li key={line.id}>
              <strong className="tabnum">{number.format(line.start)} – {number.format(line.end)} {line.speaker}</strong> {line.text}
              {line.words.length > 0 && <details>
                <summary className="cursor-pointer">{t("listen.withTimes")}</summary>
                {line.words.map((word, index) => <p key={index} className="tabnum">{number.format(word.start)} – {number.format(word.end)} {word.text}</p>)}
              </details>}
            </li>)}
          </ol>
          <p className="text-[12px]">{t("listen.alignHint")}</p>
          <div className="flex flex-wrap gap-3 text-[13px]">
            <button onClick={() => setPreview(undefined)}>{t("common.cancel")}</button>
            <Tip text={t("listen.alignHint")}><button className="rounded-lg px-3 py-2 bg-[var(--color-accent)] text-[var(--color-on-accent)]" onClick={event => {
              event.currentTarget.disabled = true;
              setPreview(undefined);
              if (text !== reference) onReference(text);
              onAlign(preview);
              onClose();
            }}>{t("uxreference.apply")}</button></Tip>
          </div>
        </>}
      </div>
    </div>
  );
}
