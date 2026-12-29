import { useId, useLayoutEffect, useRef, useState, type FocusEvent, type MouseEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { HelpCircle } from "lucide-react";
import { useEscapeLayer } from "../lib/escape";
import { tipPlacement, watchPopup } from "../lib/popupPlacement";

let dismissActiveTip: (() => void) | undefined;

/** The explanation's popup beside `anchor`: open while hovered or focused, closed by Esc; drawn over the window so a
 * scrolling panel does not clip it. */
function useTip(text: string) {
  const [mode, setMode] = useState<"closed" | "preview" | "pinned">("closed");
  const open = mode !== "closed";
  const [place, setPlace] = useState<ReturnType<typeof tipPlacement> | null>(null);
  const anchor = useRef<HTMLSpanElement>(null);
  const tip = useRef<HTMLSpanElement>(null);
  const leaveTimer = useRef<number | undefined>(undefined);
  const id = useId();
  useEscapeLayer(() => setMode("closed"), open, false);
  function inside(target: EventTarget | null) {
    return target instanceof Node && (anchor.current?.contains(target) || tip.current?.contains(target));
  }
  function cancelLeave() {
    window.clearTimeout(leaveTimer.current);
  }
  useLayoutEffect(() => {
    const target = anchor.current;
    const tooltip = tip.current;
    if (!open || !target || !tooltip) return;
    return watchPopup(target, () => setPlace(tipPlacement(target, tooltip)));
  }, [open, text]);
  useLayoutEffect(() => {
    if (!open) return;
    // The previous anchor may still have keyboard focus when another explanation opens.
    dismissActiveTip?.();
    const dismiss = () => setMode("closed");
    dismissActiveTip = dismiss;
    function dismissOutside(event: PointerEvent) {
      if (!inside(event.target)) dismiss();
    }
    document.addEventListener("pointerdown", dismissOutside, true);
    return () => {
      if (dismissActiveTip === dismiss) dismissActiveTip = undefined;
      document.removeEventListener("pointerdown", dismissOutside, true);
      cancelLeave();
    };
  }, [open]);
  function preview() {
    cancelLeave();
    setMode((current) => current === "closed" ? "preview" : current);
  }
  function activate(touch: boolean) {
    cancelLeave();
    // A tap can produce both hover and focus before its click. Only a previous activation counts as a second tap.
    setMode((current) => current === "closed" || (touch && current === "preview") ? "pinned" : "closed");
  }
  function leave(event: MouseEvent) {
    cancelLeave();
    const next = event.nativeEvent.relatedTarget;
    if (mode !== "preview" || inside(document.activeElement) || inside(next)) return;
    // Crossing the gap hits the content underneath; leaving the window has no related element.
    if (next instanceof Element) leaveTimer.current = window.setTimeout(() => setMode("closed"), 300);
    else setMode("closed");
  }
  function blur(event: FocusEvent) {
    if (!inside(event.relatedTarget)) setMode("closed");
  }
  const popup = open && createPortal(
    <span ref={tip} id={id} role="tooltip"
      onMouseEnter={cancelLeave} onMouseLeave={leave} onBlur={blur}
      onMouseDown={(e) => e.preventDefault()} onClick={(e) => e.stopPropagation()}
      style={{ left: place?.left, top: place?.top, bottom: place?.bottom, width: place?.width, maxHeight: place?.maxHeight }}
      className={`fixed z-[90] ${place?.scrollable ? "overflow-auto" : ""} wrap-anywhere rounded-lg border border-[var(--color-border)] bg-[var(--color-overlay)] px-2.5 py-1.5 text-[12px] leading-snug text-[var(--color-text)] normal-case tracking-normal font-normal shadow-xl anim-pop`}>
      {text}
    </span>,
    document.body,
  );
  const events = { onMouseEnter: preview, onMouseLeave: leave, onFocus: preview, onBlur: blur };
  return { open, activate, anchor, id, popup, events };
}

/** A faint «?» beside a label, a toggle or a list, which have no hover of their own: hover, focus or a tap opens what
 * the control does and how it works. */
export default function Hint({ text }: { text: string }) {
  const { open, activate, anchor, id, popup, events } = useTip(text);
  const touch = useRef(false);
  return (
    <>
      <span ref={anchor} tabIndex={0} role="button" aria-label={text} aria-describedby={open ? id : undefined} {...events}
        onPointerDown={(e) => { touch.current = e.pointerType === "touch"; }}
        onPointerCancel={() => { touch.current = false; }}
        onClickCapture={(e) => {
          e.preventDefault();
          e.stopPropagation();
          activate(touch.current);
          touch.current = false;
        }}
        onKeyDown={(e) => {
          if (e.key !== "Enter" && e.key !== " ") return;
          e.preventDefault();
          e.stopPropagation();
          if (!e.repeat) activate(false);
        }}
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
    <>
      <span ref={anchor} aria-describedby={open ? id : undefined} {...events} className={className}>
        {children}
      </span>
      {popup}
    </>
  );
}
