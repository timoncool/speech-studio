import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useEscapeLayer } from "../../lib/escape";
import { useTranslation } from "react-i18next";
import { FileText, Loader2, Trash2 } from "lucide-react";
import { errorText } from "../../lib/voices";
import type { speechApi } from "../../lib/speech";
import ConfirmDialog from "../ConfirmDialog";
import FieldDictation from "../FieldDictation";

type Replacement = Parameters<typeof speechApi.replaceText>[1];
type Split = NonNullable<Replacement["split"]>;
type FileSplit = Exclude<Split, "markers">;
type Selection = { files: File[] } & (
  | { state: "reading" }
  | { state: "failed"; message: string }
  | { state: "ready"; chapters: NonNullable<Replacement["files"]> }
);

export default function ProjectTextDialog({ hasBlocks, onClose, onReplace, blocked = false }: {
  blocked?: boolean;
  hasBlocks: boolean;
  onClose: () => void;
  /** Replaces the project's text as a whole; the editor saves what waits first and drops the saves of the old text. */
  onReplace: (body: Replacement) => Promise<void>;
}) {
  const { t } = useTranslation();
  const [name, setName] = useState("");
  const [text, setText] = useState("");
  const [split, setSplit] = useState<Split>("paragraphs");
  const [fileSplit, setFileSplit] = useState<FileSplit>("paragraphs");
  const [selection, setSelection] = useState<Selection | null>(null);
  const picker = useRef<HTMLInputElement>(null);
  const reading = useRef<symbol | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState<"replace" | "clear" | null>(null);
  const running = useRef(false);
  const input = useRef<HTMLTextAreaElement>(null);
  const [error, setError] = useState<string | null>(null);
  const close = () => {
    if (blocked || running.current) return;
    reading.current = null;
    onClose();
  };
  useEscapeLayer(close, !blocked);
  const cancelRead = useCallback(() => {
    if (!reading.current) return;
    reading.current = null;
    setSelection(null);
  }, []);
  useLayoutEffect(() => {
    const field = picker.current!;
    field.addEventListener("cancel", cancelRead);
    return () => {
      field.removeEventListener("cancel", cancelRead);
      reading.current = null;
    };
  }, [cancelRead]);
  const fromFiles = selection !== null;
  useEffect(() => { if (!blocked && !fromFiles) input.current?.focus(); }, [blocked, fromFiles]);
  if (blocked && confirming) setConfirming(null);
  const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";
  const tool = "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";

  const chooseFiles = async (files: File[]) => {
    if (blocked || running.current || confirming) return;
    if (!files.length) return cancelRead();
    const request = Symbol();
    reading.current = request;
    setSelection({ state: "reading", files });
    setError(null);
    try {
      const chapters = await Promise.all(files.map(async (file) => {
        const name = file.name.replace(/^.*[\\/]/, "");
        if (!/\.(txt|md)$/i.test(name)) throw new Error(`${name}: ${t("speech.textReplaceFiles")}`);
        const content = await file.text();
        if (!content.trim()) throw new Error(t("speech.emptyImportFile", { name }));
        return { name, text: content };
      }));
      if (reading.current === request) setSelection({ state: "ready", files, chapters });
    } catch (e) {
      if (reading.current === request) setSelection({ state: "failed", files, message: errorText(e) });
    } finally {
      if (reading.current === request) reading.current = null;
    }
  };

  const mode = fromFiles ? fileSplit : split;
  const canReplace = selection ? selection.state === "ready" : !!text.trim();
  const run = async (clear: boolean) => {
    if (blocked || running.current || reading.current || (!clear && !canReplace)) return;
    let body: Replacement;
    if (clear) body = { text: "", split: mode === "markers" ? "paragraphs" : mode };
    else if (selection) {
      if (selection.state !== "ready") return;
      body = { text: "", split: fileSplit, files: selection.chapters };
    } else body = { text, split };
    if (!clear && name.trim()) body.name = name.trim();
    running.current = true;
    setBusy(true);
    setError(null);
    try {
      await onReplace(body);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setConfirming(null);
      running.current = false;
      setBusy(false);
    }
  };

  return (
    <div inert={blocked} className="fixed inset-0 z-[60] grid place-items-center glass-scrim anim-fade" onClick={close}>
      <div role="dialog" aria-modal="true" aria-label={t("speech.textReplace")} inert={!!confirming} className="w-[min(94vw,640px)] max-h-[94vh] overflow-y-auto rounded-xl glass-panel anim-pop p-5 space-y-3" onClick={(e) => e.stopPropagation()}>
        <h2 className="font-semibold">{t("uxfind.script")}</h2>
        {hasBlocks && <p className="text-[12px] text-[var(--color-warn)]">{t("uxfind.warning")}</p>}
        {!fromFiles && <p className="text-[12px] leading-5 text-[var(--color-muted)]">{t("speech.markupHint")}</p>}
        {error && !blocked && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
        <input value={name} onChange={(e) => setName(e.target.value)} disabled={busy}
          aria-label={t("speech.textReplaceName")} placeholder={t("speech.textReplaceName")} className={field} />
        <div className="flex flex-wrap gap-2">
          <button className={tool} disabled={busy} onClick={() => picker.current?.click()}>{t("speech.textReplaceFiles")}</button>
          <input ref={picker} hidden type="file" multiple accept=".txt,.md" disabled={busy} aria-label={t("speech.textReplaceFiles")}
            onChange={(e) => {
              const files = e.target.files ? Array.from(e.target.files) : [];
              e.target.value = "";
              void chooseFiles(files);
            }} />
          {selection && <button className={tool} disabled={busy} onClick={() => {
            reading.current = null;
            setSelection(null);
            setError(null);
          }}>{t("speech.way_text")}</button>}
        </div>
        {selection ? (
          <div className="space-y-2 text-[12px]">
            <p className="text-[var(--color-muted)]">{t("speech.filesChaptersHint")}</p>
            <ol className="max-h-48 overflow-y-auto break-all">
              {selection.files.map((file, index) => <li key={index}>{file.name}</li>)}
            </ol>
            {selection.state === "reading" && <p role="status">{t("status.working")}</p>}
            {selection.state === "failed" && <>
              <p role="alert" className="text-[var(--color-warn)] break-words">{selection.message}</p>
              <button className={tool} disabled={busy} onClick={() => void chooseFiles(selection.files)}>{t("url.retry")}</button>
            </>}
          </div>
        ) : (
          <div className="dictation-field">
            <textarea ref={input} value={text} disabled={busy} onChange={(e) => setText(e.target.value)} spellCheck={false} rows={12}
              aria-label={t("speech.text")} placeholder={t("speech.textReplacePlaceholder")} className={`${field} mono resize-y min-h-40`} />
            <FieldDictation inset area={input} value={text} onChange={setText} targetKey="replace-text" disabled={blocked || busy || !!confirming} />
          </div>
        )}
        <div className="flex flex-wrap items-center gap-2 text-[12px]">
          <label className="inline-flex items-center gap-1.5">{t("speech.splitMode")}
            <select value={mode} disabled={busy} onChange={(e) => {
              if (fromFiles) setFileSplit(e.target.value as FileSplit);
              else setSplit(e.target.value as Split);
            }} className={field + " w-auto"}>
              <option value="paragraphs">{t("speech.splitParagraphs")}</option>
              <option value="blank">{t("speech.splitBlank")}</option>
              <option value="lines">{t("speech.splitLines")}</option>
              {!fromFiles && <option value="markers">{t("speech.splitMarkers")}</option>}
            </select>
          </label>
          {mode === "markers" && <p className="text-[var(--color-muted)]">{t("speech.splitMarkersHint")}</p>}
        </div>
        <div className="flex flex-wrap items-center justify-end gap-2">
          <button onClick={close} disabled={busy} className={tool}>{t("a11y.close")}</button>
          {hasBlocks && (
            <button onClick={() => setConfirming("clear")} disabled={busy || selection?.state === "reading"} className={`${tool} text-[var(--color-warn)]`}>
              <Trash2 size={13} />{t("speech.clearProject")}
            </button>
          )}
          <button onClick={() => setConfirming("replace")} disabled={busy || !canReplace}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold disabled:opacity-40">
            {busy ? <Loader2 size={13} className="animate-spin" /> : <FileText size={13} />}{t("speech.textReplaceDo")}
          </button>
        </div>
      </div>
      {!blocked && confirming && (
        <ConfirmDialog
          title={t(confirming === "clear" ? "speech.clearProjectTitle" : "speech.textReplaceTitle")}
          message={t(confirming === "clear" ? "speech.clearProjectMessage" : "uxfind.warning")}
          confirmLabel={t(confirming === "clear" ? "speech.clearProject" : "speech.textReplaceDo")}
          danger={confirming === "clear" || hasBlocks}
          onCancel={() => setConfirming(null)}
          onConfirm={() => run(confirming === "clear")} />
      )}
    </div>
  );
}
