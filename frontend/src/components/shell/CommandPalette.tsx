import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Search } from "lucide-react";
import { useAllCommands } from "../../lib/commands";
import { topDialog, useEscapeLayer } from "../../lib/escape";

export const OPEN_PALETTE_EVENT = "speech:open-palette";

export default function CommandPalette({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const all = useAllCommands();
  const [query, setQuery] = useState("");
  const [at, setAt] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const origin = useRef<Element | null>(null);
  const listId = useId();
  useEscapeLayer(onClose, true, true, dialog);
  useLayoutEffect(() => {
    origin.current = document.activeElement;
    input.current?.focus();
  }, []);
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const shown = all.filter((c) => !c.disabled && words.every((w) => `${c.label} ${c.group}`.toLowerCase().includes(w)));
  const selected = Math.min(at, shown.length - 1);
  useLayoutEffect(() => {
    dialog.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
  }, [selected, query]);
  const run = (k: number) => {
    const c = shown[k];
    if (!c) return;
    onClose();
    // A replacement dialog must remember the launcher, not the disappearing input.
    if (origin.current instanceof HTMLElement) origin.current.focus();
    c.run();
  };
  const keys = useRef({ shown, selected, run });
  useLayoutEffect(() => {
    keys.current = { shown, selected, run };
  });
  // On the window, not the field: an agent's typing leaves the field, and Enter still has to run the pick.
  useEffect(() => {
    const h = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.keyCode === 229 || topDialog() !== dialog.current) return;
      const { shown: list, selected: k, run: go } = keys.current;
      if (!list.length) return;
      if (e.key === "ArrowDown") { e.preventDefault(); setAt(Math.min(list.length - 1, k + 1)); }
      else if (e.key === "ArrowUp") { e.preventDefault(); setAt(Math.max(0, k - 1)); }
      else if (e.key === "Enter") { e.preventDefault(); if (!e.repeat) go(k); }
    };
    window.addEventListener("keydown", h);
    return () => window.removeEventListener("keydown", h);
  }, []);
  return (
    <div className="fixed inset-0 z-[70] flex items-start justify-center bg-[var(--scrim)] px-4 pt-[12vh]" onClick={onClose}>
      <div ref={dialog} role="dialog" aria-modal="true" aria-label={t("palette.title")} onClick={(e) => e.stopPropagation()}
        className="w-full max-w-[560px] min-w-0 max-h-[80%] flex flex-col rounded-xl glass-panel anim-pop overflow-hidden">
        <div className="flex items-center gap-2 px-3 py-2.5 border-b border-[var(--color-border)]">
          <Search size={15} className="text-[var(--color-muted)]" />
          <input ref={input} value={query} onChange={(e) => { setQuery(e.target.value); setAt(0); }} placeholder={t("palette.placeholder")} aria-label={t("palette.title")}
            role="combobox" aria-expanded="true" aria-controls={listId} aria-autocomplete="list"
            aria-activedescendant={selected >= 0 ? `${listId}-${selected}` : undefined}
            className="min-w-0 flex-1 bg-transparent text-[14px] focus-visible:outline-[var(--color-accent)]" />
        </div>
        {shown.length === 0 && <div role="status" className="px-3 py-2 text-[13px] text-[var(--color-muted)]">{t("palette.none")}</div>}
        <ul id={listId} role="listbox" aria-label={t("palette.title")} className="min-h-0 max-h-[50vh] overflow-y-auto overscroll-contain p-1.5">
          {shown.map((c, k) => (
            <li key={`${c.group}:${c.id}`} id={`${listId}-${k}`} role="option" aria-selected={k === selected} onMouseMove={() => setAt(k)} onClick={() => run(k)}
              className={`flex items-center gap-3 px-3 py-2 rounded-md cursor-pointer text-[13px] wrap-anywhere ${k === selected ? "bg-[var(--color-surface-2)]" : ""}`}>
              <span className="min-w-0 flex-1">{c.label}</span>
              <span className="text-[11px] text-[var(--color-muted)]">{c.group}</span>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
