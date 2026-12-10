import { useState } from "react";
import { useTranslation } from "react-i18next";
import { FileText, Loader2, Trash2 } from "lucide-react";
import { errorText } from "../../lib/voices";
import ConfirmDialog from "../ConfirmDialog";

/** The text of a whole project replaced by a pasted one (split as at creation), or the project cleared: its name,
 * settings and cast stay. The takes of the removed blocks stay on disk. */
export default function ProjectTextDialog({ hasBlocks, onClose, onReplace }: {
  hasBlocks: boolean;
  onClose: () => void;
  /** Replaces the project's text as a whole; the editor saves what waits first and drops the saves of the old text. */
  onReplace: (body: { text: string; split: "paragraphs" | "blank" | "lines" }) => Promise<void>;
}) {
  const { t } = useTranslation();
  const [text, setText] = useState("");
  const [split, setSplit] = useState<"paragraphs" | "blank" | "lines">("paragraphs");
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState<"replace" | "clear" | null>(null);
  const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";
  const tool = "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";

  // Ошибка уходит в ConfirmDialog: он показывает её и снова включает кнопки, чтобы действие можно было повторить.
  const run = async (clear: boolean) => {
    setBusy(true);
    try {
      await onReplace({ text: clear ? "" : text, split });
      setConfirming(null);
    } catch (e) {
      throw new Error(errorText(e), { cause: e });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={() => { if (!busy) onClose(); }}>
      <div role="dialog" aria-modal="true" aria-label={t("speech.textReplace")} className="w-[min(94vw,640px)] rounded-xl glass-panel anim-pop p-5 space-y-3" onClick={(e) => e.stopPropagation()}>
        <h2 className="font-semibold">{t("speech.textReplace")}</h2>
        <p className="text-[12px] leading-5 text-[var(--color-muted)]">{t("speech.textReplaceHint")}</p>
        <textarea value={text} onChange={(e) => setText(e.target.value)} spellCheck={false} rows={12} placeholder={t("speech.textReplacePlaceholder")}
          className={`${field} mono resize-y min-h-40`} />
        <div className="flex flex-wrap items-center gap-2 text-[12px]">
          <label className="inline-flex items-center gap-1.5">{t("speech.splitMode")}
            <select value={split} onChange={(e) => setSplit(e.target.value as typeof split)} className={field + " w-auto"}>
              <option value="paragraphs">{t("speech.splitParagraphs")}</option>
              <option value="blank">{t("speech.splitBlank")}</option>
              <option value="lines">{t("speech.splitLines")}</option>
            </select>
          </label>
        </div>
        <div className="flex flex-wrap items-center justify-end gap-2">
          <button onClick={onClose} disabled={busy} className={tool}>{t("a11y.close")}</button>
          {hasBlocks && (
            <button onClick={() => setConfirming("clear")} disabled={busy} className={`${tool} text-[var(--color-warn)]`}>
              <Trash2 size={13} />{t("speech.clearProject")}
            </button>
          )}
          <button onClick={() => setConfirming("replace")} disabled={busy || !text.trim()}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold disabled:opacity-40">
            {busy ? <Loader2 size={13} className="animate-spin" /> : <FileText size={13} />}{t("speech.textReplaceDo")}
          </button>
        </div>
      </div>
      {confirming && (
        <ConfirmDialog
          title={t(confirming === "clear" ? "speech.clearProjectTitle" : "speech.textReplaceTitle")}
          message={t(confirming === "clear" ? "speech.clearProjectMessage" : "speech.textReplaceMessage")}
          confirmLabel={t(confirming === "clear" ? "speech.clearProject" : "speech.textReplaceDo")}
          danger={confirming === "clear"}
          onCancel={() => setConfirming(null)}
          onConfirm={() => run(confirming === "clear")} />
      )}
    </div>
  );
}
