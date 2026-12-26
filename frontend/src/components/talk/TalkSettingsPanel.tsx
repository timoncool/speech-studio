import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { currentUiZoom, UI_SCALE_EVENT } from "../../lib/uiScale";

const tabs = ["mic", "voice", "speaker"] as const;
export type SettingsTab = typeof tabs[number];

function panelBounds() {
  const zoom = currentUiZoom();
  return {
    width: Math.min(360, window.innerWidth / zoom - 16),
    maxHeight: window.innerHeight / zoom - 16,
  };
}

export default function TalkSettingsPanel({ tab, onTabChange, onClose, children }: {
  tab: SettingsTab;
  onTabChange: (tab: SettingsTab) => void;
  onClose: () => void;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const id = useId();
  const dialog = useRef<HTMLDivElement>(null);
  const [bounds, setBounds] = useState(panelBounds);
  useEscapeLayer(onClose, true, false);

  useLayoutEffect(() => {
    dialog.current?.querySelector<HTMLButtonElement>('[aria-selected="true"]')?.focus();
    const resize = () => setBounds(panelBounds());
    window.addEventListener("resize", resize);
    window.addEventListener(UI_SCALE_EVENT, resize);
    return () => {
      window.removeEventListener("resize", resize);
      window.removeEventListener(UI_SCALE_EVENT, resize);
    };
  }, []);

  const short = bounds.maxHeight < 220;
  return createPortal(
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--scrim)]"
      onClick={(event) => { if (event.target === event.currentTarget) onClose(); }}>
      <div ref={dialog} role="dialog" aria-modal="true" aria-labelledby={id} style={bounds}
        className={`min-w-0 wrap-anywhere rounded-xl border border-[var(--color-border)] bg-[var(--color-surface)] shadow-xl text-[var(--color-text)] [&_:focus-visible]:outline-2 [&_:focus-visible]:outline-[var(--color-accent)] ${short ? "overflow-y-auto" : "flex flex-col"}`}
        onKeyDown={(event) => {
          if (event.key !== "Tab" || !event.currentTarget.contains(event.target as Node)) return;
          const items = Array.from(event.currentTarget.querySelectorAll<HTMLElement>("button, input, select, [tabindex]"))
            .filter((item) => !item.hasAttribute("disabled") && item.getAttribute("tabindex") !== "-1");
          const first = items[0];
          const last = items[items.length - 1];
          if (event.target === (event.shiftKey ? first : last)) {
            event.preventDefault();
            (event.shiftKey ? last : first).focus();
          }
        }}>
        <div className="shrink-0 p-2 pb-0">
          <div className="mb-2 flex items-center justify-between gap-2 pl-1">
            <h2 id={id} className="text-[13px] font-semibold">{t("talk.settings")}</h2>
            <button type="button" className="grid size-9 shrink-0 place-items-center rounded-full hover:bg-[var(--color-surface-2)]"
              onClick={onClose} {...named(t("a11y.close"))}><X size={16} /></button>
          </div>
          <div role="tablist" aria-labelledby={id} className="flex flex-wrap gap-1 rounded-lg bg-[var(--color-surface-2)] p-1">
            {tabs.map((name, index) => (
              <button key={name} type="button" role="tab" id={`${id}-${name}`} aria-controls={`${id}-panel-${name}`}
                aria-selected={tab === name} tabIndex={tab === name ? 0 : -1} onClick={() => onTabChange(name)}
                onKeyDown={(event) => {
                  let next: number;
                  switch (event.key) {
                    case "ArrowLeft": next = (index + tabs.length - 1) % tabs.length; break;
                    case "ArrowRight": next = (index + 1) % tabs.length; break;
                    case "Home": next = 0; break;
                    case "End": next = tabs.length - 1; break;
                    default: return;
                  }
                  event.preventDefault();
                  onTabChange(tabs[next]);
                  document.getElementById(`${id}-${tabs[next]}`)?.focus();
                }}
                className={`grow max-w-full min-h-9 rounded-md px-2 py-1 text-[12px] font-medium transition-colors ${tab === name ? "bg-[var(--color-surface)] text-[var(--color-text)] shadow-sm" : "text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
                {t(`talk.tab_${name}`)}
              </button>
            ))}
          </div>
        </div>
        {tabs.map((name) => (
          <div key={name} role="tabpanel" id={`${id}-panel-${name}`} aria-labelledby={`${id}-${name}`} hidden={tab !== name}
            className={`min-h-0 space-y-4 p-3 [&_canvas]:min-w-0 [&_input]:min-w-0 [&_select]:min-w-0 ${short ? "" : "overflow-y-auto overscroll-contain"}`}>
            {tab === name && children}
          </div>
        ))}
      </div>
    </div>,
    document.body,
  );
}
