import { useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2, TriangleAlert } from "lucide-react";
import { topDialog, useEscapeLayer } from "../lib/escape";

export default function ConfirmDialog({ title, message, confirmLabel, danger = false, disabled = false, onConfirm, onCancel }: {
  title: string;
  message: string;
  confirmLabel: string;
  danger?: boolean;
  /** The action cannot go ahead now (the message says why): only Cancel. */
  disabled?: boolean;
  onConfirm: () => void | Promise<void>;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const confirmRef = useRef<HTMLButtonElement>(null);
  const initialFocus = useRef(true);
  const titleId = useId();
  const messageId = useId();
  const dialog = useRef<HTMLDivElement>(null);
  useEscapeLayer(() => { if (!busy) onCancel(); }, true, true, dialog);

  const runConfirm = async () => {
    if (busy || disabled) return;
    setBusy(true);
    setError(null);
    try {
      await onConfirm();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  };

  useLayoutEffect(() => {
    if (dialog.current !== topDialog()) return;
    if (busy) {
      dialog.current?.focus();
      return;
    }
    if (danger || disabled || error !== null) cancelRef.current?.focus();
    else if (initialFocus.current) confirmRef.current?.focus();
    initialFocus.current = false;
  }, [busy, danger, disabled, error]);

  return (
    <div className="fixed inset-0 z-[70] grid place-items-center glass-scrim anim-fade" onClick={(e) => { e.stopPropagation(); if (!busy) onCancel(); }}>
      <div ref={dialog} tabIndex={-1} role="alertdialog" aria-modal="true" aria-labelledby={titleId} aria-describedby={messageId}
        className="w-[min(92vw,420px)] rounded-xl glass-panel anim-pop p-5" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-start gap-3">
          {danger && <TriangleAlert size={18} className="shrink-0 mt-0.5 text-[var(--color-warn)]" />}
          <div className="min-w-0 flex-1">
            <h2 id={titleId} className="font-semibold text-[15px]">{title}</h2>
            <p id={messageId} className="mt-1.5 text-[13px] leading-relaxed text-[var(--color-muted)] break-words">{message}</p>
          </div>
        </div>
        {error && <p role="alert" className="mt-3 mono text-[11px] text-[var(--color-warn)] break-words">{error}</p>}
        <div className="mt-5 flex justify-end gap-2">
          <button ref={cancelRef} type="button" onClick={onCancel} disabled={busy}
            className="px-3.5 py-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[13px] text-[var(--color-text)] hover:border-[var(--color-accent)] disabled:opacity-40 transition-colors">
            {t("common.cancel")}
          </button>
          <button ref={confirmRef} type="button" onClick={() => { void runConfirm(); }} disabled={busy || disabled}
            className={`inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-[13px] font-semibold disabled:opacity-60 ${danger ? "confirm-danger" : "transition bg-[var(--color-accent)] text-[var(--color-on-accent)] hover:brightness-105"}`}>
            {busy && <Loader2 size={13} className="animate-spin" />}{confirmLabel}
          </button>
        </div>
      </div>
    </div>
  );
}
