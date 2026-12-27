import { useLayoutEffect, type RefObject } from "react";

const selector = "button:not(:disabled),input:not(:disabled),select:not(:disabled),textarea:not(:disabled),summary,a[href],audio[controls],[tabindex]:not([tabindex='-1'])";
type Layer = { panel: HTMLElement; opener: HTMLElement | null };
const layers: Layer[] = [];
let uncover = () => {};

// A portal can cover another dialog without unmounting that dialog's controls or draft.
function coverBackground(panel: HTMLElement) {
  const changed: HTMLElement[] = [];
  let branch = panel.parentElement!;
  while (branch.parentElement) {
    for (const other of branch.parentElement.children) {
      if (other !== branch && other instanceof HTMLElement && !other.inert) {
        other.inert = true;
        changed.push(other);
      }
    }
    branch = branch.parentElement;
    if (branch === document.body) break;
  }
  return () => { for (const element of changed) element.inert = false; };
}

function controls(panel: HTMLElement) {
  return [...panel.querySelectorAll<HTMLElement>(selector)].filter(n =>
    n.tabIndex !== -1 && n.getClientRects().length && !n.closest("[inert]"));
}

function focusFirst(panel: HTMLElement) {
  (panel.querySelector<HTMLElement>("[data-dialog-initial]") ?? controls(panel)[0] ?? panel).focus({ preventScroll: true });
}

function trap(e: KeyboardEvent) {
  const top = layers.at(-1)?.panel;
  if (!top || e.key !== "Tab") return;
  const items = controls(top);
  const current = document.activeElement;
  if (!items.length) { e.preventDefault(); top.focus(); return; }
  // Keep normal browser behavior within native audio controls.
  const beforeControls = current === top || current === top.querySelector("[data-dialog-initial]");
  if ((e.shiftKey && (current === items[0] || beforeControls || !top.contains(current))) ||
    (!e.shiftKey && (current === items.at(-1) || !top.contains(current)))) {
    e.preventDefault();
    (e.shiftKey ? items.at(-1)! : items[0]).focus();
  }
}

function stayInside(e: FocusEvent) {
  const top = layers.at(-1)?.panel;
  if (top?.isConnected && e.target instanceof Node && !top.contains(e.target)) focusFirst(top);
}

export function useDialogFocus(ref: RefObject<HTMLDivElement | null>, active = true, contentKey?: string) {
  useLayoutEffect(() => {
    const panel = ref.current;
    if (!panel || !active) return;
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const layer = { panel, opener };
    const first = layers.length === 0;
    layers.push(layer);
    uncover();
    uncover = coverBackground(panel);
    if (first) {
      document.addEventListener("keydown", trap, true);
      document.addEventListener("focusin", stayInside, true);
    }
    focusFirst(panel);
    return () => {
      const wasTop = layers.at(-1) === layer;
      layers.splice(layers.indexOf(layer), 1);
      if (!wasTop) return;
      uncover();
      const next = layers.at(-1)?.panel;
      uncover = next ? coverBackground(next) : () => {};
      if (!next) {
        document.removeEventListener("keydown", trap, true);
        document.removeEventListener("focusin", stayInside, true);
      }
      if (opener?.isConnected && !opener.closest("[inert]") && (!next || next.contains(opener))) {
        opener.focus({ preventScroll: true });
      } else if (next) focusFirst(next);
    };
  }, [ref, active]);
  useLayoutEffect(() => {
    const panel = ref.current;
    if (active && panel && layers.at(-1)?.panel === panel && !panel.contains(document.activeElement)) focusFirst(panel);
  }, [ref, active, contentKey]);
}
