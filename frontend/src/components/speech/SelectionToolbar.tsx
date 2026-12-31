import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ChevronDown, Sparkles, X } from "lucide-react";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { currentUiZoom, UI_SCALE_EVENT } from "../../lib/uiScale";

type SelectionProps = {
  count: string;
  emotions: string[];
  setEmotion: (value: string) => void;
  busy: boolean;
  onApprove: () => void;
  onVoice: () => void;
  onStress: () => void;
  onSpell: () => void;
  canSpell: boolean;
  spelling: boolean;
  onHideShow: () => void;
  onDelete: () => void;
  onSelectAll: () => void;
  onClear: () => void;
};

export default function SelectionToolbar({
  count, emotions, setEmotion, busy, onApprove, onVoice, onStress, onHideShow, onDelete, onSelectAll, onClear,
  onSpell, canSpell, spelling,
}: SelectionProps) {
  const { t, i18n } = useTranslation();
  const bar = useRef<HTMLDivElement>(null);
  const row = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const group = useRef<HTMLDivElement>(null);
  const moveFocus = useRef(false);
  const panelId = useId();
  const countId = useId();
  const labels = JSON.stringify([i18n.language, count.length, emotions]);
  const [fold, setFold] = useState<{ labels: string; width: number } | null>(null);
  const compact = fold?.labels === labels;
  const [open, setOpen] = useState(false);
  const expanded = compact && open;

  useLayoutEffect(() => {
    const container = bar.current!;
    const strip = row.current!;
    if (moveFocus.current) {
      moveFocus.current = false;
      const target = compact ? trigger.current : group.current?.querySelector<HTMLElement>("select, button");
      target?.focus({ preventScroll: true });
    }
    const measure = () => {
      const zoom = currentUiZoom();
      const rect = container.getBoundingClientRect();
      // Remember the unwrapped row in layout pixels while its controls are unmounted.
      const width = compact ? fold.width : strip.getBoundingClientRect().width / zoom;
      if (width <= rect.width / zoom) {
        if (trigger.current === document.activeElement) moveFocus.current = true;
        setFold(null);
        setOpen(false);
      } else if (!compact) {
        if (group.current?.contains(document.activeElement)) moveFocus.current = true;
        setFold({ labels, width });
      } else if (expanded && group.current) {
        const above = rect.top;
        const below = window.innerHeight - rect.bottom;
        const panel = group.current;
        panel.style.top = below >= above ? "100%" : "auto";
        panel.style.bottom = below >= above ? "auto" : "100%";
        panel.style.maxHeight = `${Math.max(0, Math.max(above, below) / zoom - 8)}px`;
      }
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(container);
    if (!compact) observer.observe(strip);
    window.addEventListener("resize", measure);
    window.addEventListener(UI_SCALE_EVENT, measure);
    return () => {
      observer.disconnect();
      const panel = strip.querySelector<HTMLElement>('[role="group"]');
      if (expanded && panel) {
        panel.style.top = "";
        panel.style.bottom = "";
        panel.style.maxHeight = "";
      }
      window.removeEventListener("resize", measure);
      window.removeEventListener(UI_SCALE_EVENT, measure);
    };
  }, [compact, expanded, fold, labels]);

  useEscapeLayer(() => {
    setOpen(false);
    trigger.current?.focus();
  }, expanded, false);

  useEffect(() => {
    if (!expanded) return;
    const outside = (event: Event) => {
      if (event.target instanceof Node && !bar.current?.contains(event.target)) setOpen(false);
    };
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("focusin", outside, true);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("focusin", outside, true);
    };
  }, [expanded]);

  const selected = t("speech.selectedCount", { n: count });
  const action = "min-h-8 rounded-md border border-[var(--color-border)] px-2.5 py-1 hover:border-[var(--color-accent)]";
  return (
    <div ref={bar} role="toolbar" aria-label={t("speech.selection")}
      className="relative min-w-0 shrink-0 border-b border-[var(--color-border)] bg-[color-mix(in_oklab,var(--color-accent)_8%,var(--color-surface))] text-[12px] [&_:focus-visible]:outline-2 [&_:focus-visible]:outline-[var(--color-accent)]">
      <div ref={row} className={`flex items-center gap-2 px-2 py-1 ${compact ? "w-full" : "w-max min-w-full whitespace-nowrap"}`}>
        <span id={countId} role="status" className="font-medium tabnum wrap-anywhere">{selected}</span>
        {compact && (
          <button type="button" ref={trigger} aria-expanded={expanded} aria-controls={expanded ? panelId : undefined}
            aria-describedby={countId} onClick={() => setOpen((value) => !value)}
            className={`${action} inline-flex min-w-0 items-center justify-center gap-1 bg-[var(--color-surface)]`}>
            <span className="truncate">{t("selectionToolbar.actions")}</span>
            <ChevronDown size={14} className={`shrink-0 ${expanded ? "rotate-180" : ""}`} />
          </button>
        )}
        {(!compact || expanded) && (
          <div ref={group} id={panelId} role="group" aria-label={t("selectionToolbar.actions")} aria-describedby={countId}
            className={compact
              ? "absolute right-2 z-40 my-1 grid w-72 max-w-[calc(100%-1rem)] grid-cols-1 gap-1 overflow-y-auto overscroll-contain rounded-lg border border-[var(--color-border)] bg-[var(--color-surface)] p-2 shadow-xl [overflow-wrap:anywhere] [&>button]:min-h-9"
              : "flex items-center gap-2"}>
            {emotions.length > 0 && (
              <select value="" onChange={(e) => setEmotion(e.target.value)} aria-label={t("speech.emotionSelected")}
                className="min-h-8 min-w-0 rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] px-1.5 py-1">
                <option value="">{t("speech.emotionSelected")}</option>
                <option value="-">{t("speech.emotionNone")}</option>
                {emotions.map((v) => <option key={v} value={v}>{t(`tags.${v}` as "tags.anger", { defaultValue: v })}</option>)}
              </select>
            )}
            <button type="button" onClick={onApprove} className={action}>{t("review.approveSelected")}</button>
            <button type="button" onClick={onVoice} disabled={busy}
              className="inline-flex min-h-8 items-center justify-center gap-1 rounded-md bg-[var(--color-accent)] px-2.5 py-1 font-medium text-[var(--color-on-accent)] disabled:opacity-40">
              <Sparkles size={12} />{t("speech.voiceSelected")}
            </button>
            <button type="button" onClick={onStress} className={action}>{t("speech.stressBlock")}</button>
            <button type="button" disabled={!canSpell || spelling} aria-busy={spelling} onClick={onSpell}
              className={`${action} disabled:opacity-40`}>{t("speech.spellNumerals")}</button>
            <button type="button" onClick={onHideShow} className={action}>{t("speech.hideShow")}</button>
            <button type="button" onClick={onDelete} className={`${action} hover:text-[var(--color-warn)]`}>{t("speech.deleteSelected")}</button>
            <button type="button" onClick={onSelectAll} className="min-h-8 rounded-md px-2.5 py-1 text-[var(--color-muted)] hover:text-[var(--color-text)]">{t("speech.selectAll")}</button>
          </div>
        )}
        <button type="button" onClick={onClear} className="ml-auto grid size-8 shrink-0 place-items-center rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("speech.selectNone"))}><X size={14} /></button>
      </div>
    </div>
  );
}
