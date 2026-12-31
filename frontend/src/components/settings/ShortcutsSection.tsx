import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { CircleAlert, RotateCcw } from "lucide-react";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { SHORTCUTS, SHORTCUT_IDS, comboOf, setBinding, takenBy, useShortcuts, type ShortcutId } from "../../lib/shortcuts";

const LABELS = {
  palette: "hotkeys.palette", modeSpeech: "hotkeys.modeSpeech", modeListening: "hotkeys.modeListening", modeLive: "hotkeys.modeLive", new: "hotkeys.new",
  settings: "hotkeys.settings", help: "hotkeys.helpWindow", fullscreen: "hotkeys.fsWindow", shortcuts: "hotkeys.help",
  search: "hotkeys.search", undo: "hotkeys.undo", redo: "hotkeys.redo",
} as const satisfies Record<ShortcutId, string>;

/** The window's shortcuts, each one set by pressing the new keys; Escape gives up, the arrow puts back its own. */
export default function ShortcutsSection() {
  const { t } = useTranslation();
  const keys = useShortcuts();
  const [recording, setRecording] = useState<ShortcutId | null>(null);
  const [clash, setClash] = useState<{ id: ShortcutId; with: ShortcutId } | null>(null);
  const conflict = useId();
  const warning = useRef<HTMLSpanElement>(null);
  useEscapeLayer(() => { setClash(null); setRecording(null); }, recording !== null, false);
  useLayoutEffect(() => {
    if (clash) warning.current?.closest("li")?.scrollIntoView?.({ block: "nearest" });
  }, [clash]);
  useEffect(() => {
    if (!recording) return;
    const take = (e: KeyboardEvent) => {
      // The active layer owns Escape and Tab. Don't bind either, or keys from IME input.
      if (e.key === "Escape" || e.key === "Tab" || e.isComposing || e.keyCode === 229) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      const combo = comboOf(e);
      if (!combo) return;
      const other = takenBy(combo, recording);
      if (other) { setClash({ id: recording, with: other }); return; }
      setClash(null);
      setBinding(recording, combo);
      setRecording(null);
    };
    window.addEventListener("keydown", take, { capture: true });
    return () => window.removeEventListener("keydown", take, { capture: true });
  }, [recording]);
  return (
    <div className="max-w-2xl rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)]/40">
      <ul aria-label={t("hotkeys.title")} className="divide-y divide-[var(--color-border)]">
        {SHORTCUT_IDS.map((id) => (
          <li key={id} data-settings-part={id} className={`grid grid-cols-[minmax(0,1fr)_auto] @[360px]:grid-cols-[minmax(0,1fr)_fit-content(50%)_auto] items-center gap-x-2 gap-y-1 px-3 py-2 first:rounded-t-lg last:rounded-b-lg ${recording === id ? "bg-[var(--color-accent)]/5" : ""}`} data-mcp-row={`shortcut ${t(LABELS[id])}: ${keys[id]}`}>
            <div className="col-span-full @[360px]:col-span-1 min-w-0 wrap-anywhere text-[13px]">
              {t(LABELS[id])}
              {clash?.id === id && <span ref={warning} id={conflict} role="alert" className="mt-0.5 flex items-start gap-1 text-[12px] leading-snug text-[var(--color-warn)]">
                <CircleAlert size={14} aria-hidden className="mt-0.5 shrink-0" />
                {t("hotkeys.taken", { action: t(LABELS[clash.with]) })}
              </span>}
            </div>
            <button type="button" onClick={() => { setClash(null); setRecording(recording === id ? null : id); }} aria-pressed={recording === id}
              aria-describedby={clash?.id === id ? conflict : undefined}
              onBlur={() => { if (recording === id) setRecording(null); if (clash?.id === id) setClash(null); }}
              className={`min-h-6 min-w-0 @[360px]:min-w-24 wrap-anywhere px-2 py-0.5 rounded border mono text-[12px] ${recording === id ? "border-[var(--color-accent)] bg-[var(--color-accent)]/10 text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-text)] hover:border-[var(--color-accent)]"}`}
              {...named(t("hotkeys.change", { action: t(LABELS[id]) }))}>{recording === id ? t("hotkeys.pressKeys") : keys[id]}</button>
            <button type="button" onClick={event => {
              event.currentTarget.parentElement?.querySelector<HTMLButtonElement>("button[aria-pressed]")?.focus();
              const other = takenBy(SHORTCUTS[id], id);
              if (other) { setClash({ id, with: other }); return; }
              setClash(null);
              setBinding(id, null);
            }} disabled={keys[id] === SHORTCUTS[id]}
              className="grid size-6 place-items-center rounded text-[var(--color-muted)] hover:text-[var(--color-text)] hover:bg-[var(--color-overlay)] disabled:invisible"
              {...named(t("hotkeys.reset", { keys: SHORTCUTS[id] }))}><RotateCcw size={14} /></button>
          </li>
        ))}
      </ul>
    </div>
  );
}
