import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AudioLines, Loader2 } from "lucide-react";
import { speechApi, type Block } from "../../lib/speech";
import { errorText } from "../../lib/voices";

/** Voice again only the words selected in a block's text, the selected phrase corrected first when it reads wrong: the
 * fragment is voiced in the block's voice and direction and put in place of those words of the active take. */
export default function FragmentRevoice({ pid, block, follow, onClose, onDone }: {
  pid: string;
  block: Block;
  follow: (jobId: string) => Promise<unknown>;
  onClose: () => void;
  onDone: () => void;
}) {
  const { t } = useTranslation();
  const [text, setText] = useState(block.text);
  const [range, setRange] = useState<[number, number] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const area = useRef<HTMLTextAreaElement | null>(null);
  const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";
  const tool = "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";

  const grab = () => {
    const el = area.current;
    if (!el) return;
    setRange(el.selectionEnd > el.selectionStart ? [el.selectionStart, el.selectionEnd] : null);
  };
  const selected = range ? text.slice(range[0], range[1]) : "";

  const run = async () => {
    if (!range) return;
    setBusy(true);
    setError(null);
    try {
      const { job_id } = await speechApi.fragmentVoice(pid, block.id, { from: range[0], to: range[1], text: text.slice(range[0], range[1]) });
      await follow(job_id);
      onDone();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={() => { if (!busy) onClose(); }}>
      <div role="dialog" aria-modal="true" aria-label={t("speech.fragmentRevoice")} className="w-[min(94vw,700px)] rounded-xl glass-panel anim-pop p-5 space-y-3" onClick={(e) => e.stopPropagation()}>
        <h2 className="font-semibold flex items-center gap-2"><AudioLines size={16} />{t("speech.fragmentRevoice")}</h2>
        <p className="text-[12px] leading-5 text-[var(--color-muted)]">{t("speech.fragmentRevoiceHint")}</p>
        <textarea ref={area} value={text} spellCheck={false} rows={8} className={`${field} mono resize-y`}
          onChange={(e) => { setText(e.target.value); setRange(null); }}
          onSelect={grab} onKeyUp={grab} onMouseUp={grab} />
        <p className="text-[11px] text-[var(--color-muted)] break-words">
          {selected.trim() ? t("speech.fragmentRevoiceChosen", { words: selected.trim() }) : t("speech.fragmentRevoiceSelect")}
        </p>
        {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
        <div className="flex items-center justify-end gap-2">
          <button onClick={onClose} disabled={busy} className={tool}>{t("a11y.close")}</button>
          <button onClick={() => void run()} disabled={busy || !selected.trim()}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold disabled:opacity-40">
            {busy ? <Loader2 size={13} className="animate-spin" /> : <AudioLines size={13} />}{t("speech.fragmentRevoiceRun")}
          </button>
        </div>
      </div>
    </div>
  );
}
