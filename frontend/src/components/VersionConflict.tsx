import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useEscapeLayer } from "../lib/escape";
import type { ConflictChoice, ProjectConflict } from "../lib/saveRecovery";
import { errorText } from "../lib/voices";
import ConfirmDialog from "./ConfirmDialog";

type Resolve = (choice: ConflictChoice) => Promise<void>;

export default function VersionConflict({ conflict, onResolve }: { conflict: ProjectConflict; onResolve: Resolve }) {
  const { t } = useTranslation();
  const title = useId();
  const message = useId();
  const layer = useRef<HTMLDivElement>(null);
  const running = useRef(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The resolver belongs to the draft the reader saw when they requested confirmation.
  const [confirming, setConfirming] = useState<{ choice: "local" | "server"; resolve: Resolve } | null>(null);
  const busy = pending || conflict.busy;
  const local = confirming?.choice === "local";
  const allowed = local ? conflict.canKeepLocal : conflict.canUseServer;
  const button = "px-3 py-2 rounded-md text-[13px] border border-[var(--color-border)] hover:border-[var(--color-accent)] disabled:opacity-50";

  useEscapeLayer(() => layer.current?.querySelector("button")?.focus());
  useEffect(() => {
    const previous = document.activeElement;
    return () => {
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, []);
  useEffect(() => {
    const root = layer.current;
    if (!root) return;
    const panel = root.querySelector<HTMLElement>('[role="alertdialog"]')!;
    const first = () => panel.querySelector<HTMLButtonElement>("button:not(:disabled)") ?? panel;
    const contain = () => {
      if (!panel.contains(document.activeElement)) first().focus();
    };
    if (!confirming || !panel.contains(document.activeElement)) first().focus();
    document.addEventListener("focusin", contain);
    return () => document.removeEventListener("focusin", contain);
  }, [confirming, busy]);

  async function run(choice: ConflictChoice, resolve: Resolve) {
    if (running.current || busy) return;
    running.current = true;
    setPending(true);
    setError(null);
    try {
      await resolve(choice);
    } catch (problem) {
      setError(errorText(problem));
    } finally {
      running.current = false;
      setPending(false);
      setConfirming(null);
    }
  }

  return (
    <div ref={layer} className="fixed inset-0 z-[80] grid place-items-center glass-scrim"
      onKeyDown={event => {
        if (event.key !== "Tab") return;
        const buttons = layer.current?.querySelectorAll<HTMLButtonElement>('[role="alertdialog"] button:not(:disabled)');
        if (!buttons?.length) { event.preventDefault(); return; }
        const first = buttons[0], last = buttons[buttons.length - 1];
        if (event.target === (event.shiftKey ? first : last)) {
          event.preventDefault();
          (event.shiftKey ? last : first).focus();
        }
      }}>
      {confirming ? (
        <div className="[&_[role=alertdialog]]:max-h-[92dvh] [&_[role=alertdialog]]:overflow-y-auto [&_.justify-end]:flex-wrap">
          <ConfirmDialog title={t("speech.conflictTitle")}
            message={t(local ? "speech.conflictConfirmOverwrite" : "speech.conflictConfirmDiscard")}
            confirmLabel={t(local ? "speech.conflictLocal" : "speech.conflictServer")}
            danger disabled={busy || !allowed}
            onCancel={() => setConfirming(null)}
            onConfirm={() => run(confirming.choice, confirming.resolve)} />
        </div>
      ) : (
        <div role="alertdialog" aria-modal="true" aria-labelledby={title} aria-describedby={message}
          tabIndex={-1} className="w-[min(92vw,460px)] max-h-[92dvh] overflow-y-auto rounded-xl glass-panel p-5 space-y-4">
          <h2 id={title} className="font-semibold">{t("speech.conflictTitle")}</h2>
          <p id={message} className="text-[13px]">{t(conflict.kind === "unknownWrite" ? "speech.conflictUnknownWrite"
            : conflict.kind === "recognitionChanged" ? "speech.conflictRecognitionChanged" : "speech.conflictMerge")}</p>
          {error && <p role="alert" className="text-[13px] text-[var(--color-warn)] break-words">{error}</p>}
          <div className="flex flex-wrap gap-2">
            <button type="button" className={button} disabled={busy} onClick={() => void run("retry", onResolve)}>{t("speech.conflictRetry")}</button>
            {conflict.canKeepLocal && <button type="button" className={button} disabled={busy}
              onClick={() => setConfirming({ choice: "local", resolve: onResolve })}>{t("speech.conflictLocal")}</button>}
            {conflict.canUseServer && <button type="button" className={button} disabled={busy}
              onClick={() => setConfirming({ choice: "server", resolve: onResolve })}>{t("speech.conflictServer")}</button>}
          </div>
        </div>
      )}
    </div>
  );
}
