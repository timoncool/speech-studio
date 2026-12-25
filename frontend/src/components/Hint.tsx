import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { HelpCircle } from "lucide-react";
import { useEscapeLayer } from "../lib/escape";
import { tipPlacement, watchPopup } from "../lib/popupPlacement";

/** The explanation's popup beside `anchor`: open while hovered or focused, closed by Esc; drawn over the window so a
 * scrolling panel does not clip it. */
function useTip(text: string) {
  const [open, setOpen] = useState(false);
  const [place, setPlace] = useState<ReturnType<typeof tipPlacement> | null>(null);
  const anchor = useRef<HTMLSpanElement>(null);
  const tip = useRef<HTMLSpanElement>(null);
  const leaveTimer = useRef<number | undefined>(undefined);
  const id = useId();
  useEscapeLayer(() => setOpen(false), open, false);
  function cancelLeave() {
    window.clearTimeout(leaveTimer.current);
  }
  useLayoutEffect(() => {
    const target = anchor.current;
    const tooltip = tip.current;
    if (!open || !target || !tooltip) return;
    const stop = watchPopup(target, () => setPlace(tipPlacement(target, tooltip)));
    return () => { stop(); cancelLeave(); };
  }, [open, text]);
  function leave() {
    // Allow the pointer to cross the gap when the explanation needs scrolling.
    if (place?.scrollable) leaveTimer.current = window.setTimeout(() => setOpen(false), 200);
    else setOpen(false);
  }
  const popup = open && createPortal(
    <span ref={tip} id={id} role="tooltip"
      onMouseEnter={cancelLeave} onMouseLeave={leave} onMouseDown={(e) => e.preventDefault()}
      style={{ left: place?.left, top: place?.top, bottom: place?.bottom, width: place?.width, maxHeight: place?.maxHeight }}
      className={`fixed z-[90] ${place?.scrollable ? "overflow-auto" : "pointer-events-none"} wrap-anywhere rounded-lg border border-[var(--color-border)] bg-[var(--color-overlay)] px-2.5 py-1.5 text-[12px] leading-snug text-[var(--color-text)] normal-case tracking-normal font-normal shadow-xl anim-pop`}>
      {text}
    </span>,
    document.body,
  );
  const events = { onMouseEnter: () => { cancelLeave(); setOpen(true); }, onMouseLeave: leave, onFocus: () => setOpen(true), onBlur: () => setOpen(false) };
  return { open, setOpen, anchor, id, popup, events };
}

/** A faint «?» beside a label, a toggle or a list, which have no hover of their own: hover, focus or a tap opens what
 * the control does and how it works. */
export default function Hint({ text }: { text: string }) {
  const { open, setOpen, anchor, id, popup, events } = useTip(text);
  return (
    <>
      <span ref={anchor} tabIndex={0} role="button" aria-label={text} aria-describedby={open ? id : undefined} {...events}
        onClick={(e) => { e.preventDefault(); e.stopPropagation(); setOpen((v) => !v); }}
        className={`cursor-help inline-flex align-middle rounded-full transition hover:opacity-100 hover:text-[var(--color-accent-2)] focus-visible:opacity-100 focus-visible:outline focus-visible:outline-1 focus-visible:outline-[var(--color-accent)] ${open ? "opacity-100 text-[var(--color-accent-2)]" : "opacity-40 text-[var(--color-muted)]"}`}>
        <HelpCircle size={12} />
      </span>
      {popup}
    </>
  );
}

/** The same explanation on a button itself, without a «?»: it opens while the button is hovered or focused. */
export function Tip({ text, children, className = "inline-flex" }: { text: string; children: ReactNode; className?: string }) {
  const { open, anchor, id, popup, events } = useTip(text);
  return (
    <span ref={anchor} aria-describedby={open ? id : undefined} {...events} className={className}>
      {children}
      {popup}
    </span>
  );
}
