import { useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AudioLines, Loader2 } from "lucide-react";
import { activeTake, charOffset, sameRecording, sourceOffsets, speechApi, type Block } from "../../lib/speech";
import { CLOUD_ENGINE_NAMES, askCloud } from "../../lib/cloudConsent";
import { errorText } from "../../lib/voices";
import { useEscapeLayer } from "../../lib/escape";
import { textareaText } from "../../lib/textareaSource";
import FieldDictation from "../FieldDictation";

function secondsRange(value: unknown): value is [number, number] {
  return Array.isArray(value) && value.length === 2 && Number.isFinite(value[0]) &&
    Number.isFinite(value[1]) && value[0] >= 0 && value[1] > value[0];
}

function fragmentOrigin(pid: string, block: Block, engine: string) {
  const take = activeTake(block);
  const ref = block.own_ref;
  const original = take?.source === "own-fragment" ? block.takes.find(candidate =>
    candidate.source === "own" && candidate.file?.trim() && candidate.file !== take.file &&
    candidate.text === ref?.text) : null;
  const timed = take && (take.source === "own" || original) && take.file?.trim() && take.key?.trim() &&
    ref?.file?.trim() && ref.text?.trim() && typeof ref.whole === "boolean" &&
    (take.cut == null || secondsRange(take.cut)) && !CLOUD_ENGINE_NAMES[engine.split(":")[0]]
    ? {
      keep_timing: true as const, expect_file: take.file, expect_ref_file: ref.file, expect_key: take.key,
      expect_cut: take.cut ? [take.cut[0], take.cut[1]] as [number, number] : null,
    } : null;
  return {
    pid, id: block.id, engine, text: block.text, active: block.active, timed,
    original: original && { ...original },
    take: take && { ...take }, start: take?.cut?.[0], end: take?.cut?.[1],
    ref: block.own_ref && { ...block.own_ref },
  };
}

function matchesOrigin(origin: ReturnType<typeof fragmentOrigin>, pid: string, block: Block, engine: string) {
  const { take, original, timed } = fragmentOrigin(pid, block, engine);
  return pid === origin.pid && block.id === origin.id && engine === origin.engine &&
    block.text === origin.text && block.active === origin.active &&
    (block.active === null || sameRecording(origin.take, take)) &&
    take?.source === origin.take?.source && !!timed === !!origin.timed &&
    (!origin.original || sameRecording(origin.original, original)) &&
    take?.cut?.[0] === origin.start && take?.cut?.[1] === origin.end &&
    block.own_ref?.file === origin.ref?.file && block.own_ref?.text === origin.ref?.text &&
    block.own_ref?.whole === origin.ref?.whole;
}

/** Voice again only the words selected in a block's text, the phrase corrected first when it reads wrong: the corrected
 * phrase replaces those words of the block's text and is voiced in the block's voice and direction, put in place of them
 * in the active take. The rest of the text is read-only, so no edit outside the phrase can be lost. The phrase goes to a
 * cloud engine only with the speech stage's consent, and a take that lost the check is told, not silently kept. */
export default function FragmentRevoice({ pid, block, engine, follow, onClose, onDone, onWarn }: {
  pid: string;
  block: Block;
  /** The engine the block is voiced with: a cloud one asks the speech-stage consent before the phrase leaves the computer. */
  engine: string;
  follow: (jobId: string) => Promise<unknown>;
  onClose: () => void;
  onDone: () => void;
  /** A take that was kept but failed the check, or a phrase whose take lost it, for the window to tell. */
  onWarn: (message: string) => void;
}) {
  const { t } = useTranslation();
  const [range, setRange] = useState<[number, number] | null>(null);
  const [phrase, setPhrase] = useState("");
  const [keepTiming, setKeepTiming] = useState(false);
  /** The text and take the range's char offsets were measured on: another window's edit moves them. */
  const [origin, setOrigin] = useState(() => fragmentOrigin(pid, block, engine));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const area = useRef<HTMLTextAreaElement | null>(null);
  const phraseArea = useRef<HTMLTextAreaElement>(null);
  const dictationId = useId();
  const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";
  const tool = "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";
  useEscapeLayer(() => { if (!busy) onClose(); });
  // the block was edited meanwhile (another window, an agent): the offsets no longer mean the selected words
  const stale = !busy && (!matchesOrigin(origin, pid, block, engine) || (keepTiming && !origin.timed));
  const running = useRef(false);
  const live = useRef<{ pid: string; block: Block; engine: string; range: typeof range; phrase: string } | null>(null);
  useLayoutEffect(() => {
    live.current = { pid, block, engine, range, phrase };
    return () => { live.current = null; };
  });

  const grab = () => {
    const el = area.current;
    if (!el) return;
    // the textarea shows CRLF-normalised text: its selection offsets are mapped back to the block's text
    const [from, to] = sourceOffsets(block.text, el.value, el.selectionStart, el.selectionEnd);
    // a selection is made on the text the block holds now, whatever changed since the dialog opened
    setOrigin(fragmentOrigin(pid, block, engine));
    setError(null);
    if (to > from) {
      setRange([from, to]);
      setPhrase(block.text.slice(from, to));
    } else {
      setRange(null);
      setPhrase("");
    }
  };
  const selected = range ? origin.text.slice(range[0], range[1]) : "";

  const run = async () => {
    if (running.current || !range || !phrase.trim()) return;
    if (stale) {
      setError(t("speech.fragmentRevoiceChanged"));
      return;
    }
    running.current = true;
    setBusy(true);
    setError(null);
    try {
      const provider = CLOUD_ENGINE_NAMES[engine.split(":")[0]];
      const timing = keepTiming ? origin.timed : null;
      if (keepTiming && (!timing || provider)) {
        setError(t("speech.fragmentRevoiceChanged"));
        return;
      }
      if (provider && !(await askCloud("speech", provider))) return;
      const stillCurrent = () => {
        const current = live.current;
        if (!current) return false;
        if (current.range !== range || current.phrase !== phrase ||
            !matchesOrigin(origin, current.pid, current.block, current.engine)) {
          setError(t("speech.fragmentRevoiceChanged"));
          return false;
        }
        return true;
      };
      if (!stillCurrent()) return;
      const body = {
        from: charOffset(origin.text, range[0]), to: charOffset(origin.text, range[1]),
        text: phrase, expect_text: origin.text, expect_take: origin.active,
      };
      const { job_id } = await speechApi.fragmentVoice(pid, origin.id,
        timing ? { ...body, ...timing } : body);
      if (!stillCurrent()) return;
      const result = (await follow(job_id)) as {
        take?: number; active?: number | null; adopted?: boolean; passed?: boolean;
        kept_timing?: boolean; range_seconds?: unknown;
      } | null;
      if (!stillCurrent()) return;
      if (result?.adopted === false) {
        setError(t("speech.fragmentRevoiceKept"));
        return;
      }
      if (keepTiming && (result?.adopted !== true || result.kept_timing !== true ||
          !secondsRange(result.range_seconds) || (result.take !== undefined && result.active !== undefined && result.active !== result.take))) {
        setError(t("speech.repairUnconfirmed"));
        return;
      }
      if (result?.passed === false) onWarn(t("speech.fragmentRevoiceFailed"));
      onDone();
    } catch (e) {
      setError(errorText(e));
    } finally {
      running.current = false;
      setBusy(false);
    }
  };

  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={() => { if (!busy) onClose(); }}>
      <div role="dialog" aria-modal="true" aria-label={t("speech.fragmentRevoice")} className="w-[min(94vw,700px)] rounded-xl glass-panel anim-pop p-5 space-y-3" onClick={(e) => e.stopPropagation()}>
        <h2 className="font-semibold flex items-center gap-2"><AudioLines size={16} />{t("speech.fragmentRevoice")}</h2>
        <p className="text-[12px] leading-5 text-[var(--color-muted)]">{t("speech.fragmentRevoiceHint")}</p>
        <textarea ref={area} value={block.text} readOnly spellCheck={false} rows={8} className={`${field} mono resize-y text-[var(--color-muted)]`}
          onSelect={grab} onKeyUp={grab} onMouseUp={grab} />
        <div className="space-y-1">
          <label htmlFor={dictationId} className="block text-[11px] text-[var(--color-muted)]">{t("speech.fragmentRevoicePhrase")}</label>
          <div className="dictation-field">
            <textarea id={dictationId} ref={phraseArea} value={textareaText(phrase)} rows={2} spellCheck={false} disabled={!range || busy} onChange={(e) => setPhrase(e.target.value)} className={`${field} mono resize-y`} />
            <FieldDictation inset area={phraseArea} value={phrase} onChange={setPhrase}
              targetKey={JSON.stringify([pid, block.id, range])} disabled={!range || busy || stale} />
          </div>
        </div>
        <p className="text-[11px] text-[var(--color-muted)] break-words">
          {range ? t("speech.fragmentRevoiceChosen", { words: selected }) : t("speech.fragmentRevoiceSelect")}
        </p>
        {(origin.timed || keepTiming) && (
          <label className="flex items-center gap-2 text-[12px]">
            <input type="checkbox" checked={keepTiming} disabled={busy}
              onChange={event => { setKeepTiming(event.target.checked); setError(null); }} />
            {t("speech.repairKeepTiming")}
          </label>
        )}
        {(stale || error) && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{stale ? t("speech.fragmentRevoiceChanged") : error}</p>}
        <div className="flex items-center justify-end gap-2">
          <button onClick={onClose} disabled={busy} className={tool}>{t("a11y.close")}</button>
          <button onClick={() => void run()} disabled={busy || stale || !range || !phrase.trim()}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold disabled:opacity-40">
            {busy ? <Loader2 size={13} className="animate-spin" /> : <AudioLines size={13} />}{t("speech.fragmentRevoiceRun")}
          </button>
        </div>
      </div>
    </div>
  );
}
