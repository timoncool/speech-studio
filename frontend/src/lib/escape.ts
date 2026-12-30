import { useLayoutEffect, useRef, type RefObject } from "react";
import { rememberDialogSource, tabInDialog } from "./dialogFocus";

// Открытые окна в порядке открытия: Escape достаётся только последнему (подтверждение внутри настроек
// закрывает себя, а не настройки).
type DialogRef = RefObject<HTMLElement | null>;
const layers: { close: () => void; covers: boolean; dialog?: DialogRef; overlay: boolean }[] = [];

/** A Hub notice is above page dialogs even when MCP replaces the page underneath. */
export function overlayOpen() {
  return layers.some(layer => layer.overlay);
}

/** Fired when a window opens over the page: what the page plays stops, its controls being under that window. */
export const LAYER_OPENED = "speech:layer-opened";

/** How many windows lie over the page's player now: a listen started under one of them would sound with no transport. */
let covering = 0;

/** Whether a dialog covers the page's player now. */
export function coveringLayerOpen(): boolean {
  return covering > 0;
}

export function topDialog() {
  return layers.findLast(layer => layer.covers)?.dialog?.current;
}

function onKey(e: KeyboardEvent) {
  if (e.isComposing || e.keyCode === 229) return;
  if (e.key === "Tab" && !e.altKey && !e.ctrlKey && !e.metaKey) {
    const root = topDialog();
    if (!root) return;
    e.preventDefault();
    e.stopPropagation();
    tabInDialog(root, e.shiftKey);
    return;
  }
  if (e.key !== "Escape" || layers.length === 0) return;
  e.stopPropagation();
  e.preventDefault();
  if (!e.repeat) layers[layers.length - 1].close();
}

/** While mounted and `active`, Escape runs `onEscape` when this is the window opened last. `covers`: the window lies
 * over the page's player (a dialog), not beside it (a side panel, a bar in the page). */
export function useEscapeLayer(onEscape: () => void, active = true, covers = true, dialog?: DialogRef, overlay = false): void {
  const latest = useRef(onEscape);
  useLayoutEffect(() => {
    latest.current = onEscape;
  });
  useLayoutEffect(() => {
    if (active && dialog?.current) return rememberDialogSource(topDialog);
  }, [active, dialog]);
  useLayoutEffect(() => {
    if (!active) return;
    const layer = { close: () => latest.current(), covers, dialog, overlay };
    if (layers.length === 0) window.addEventListener("keydown", onKey, true);
    const above = overlay ? -1 : layers.findIndex(item => item.overlay);
    if (above < 0) layers.push(layer);
    else layers.splice(above, 0, layer);
    if (covers) {
      covering += 1;
      window.dispatchEvent(new Event(LAYER_OPENED));
    }
    return () => {
      layers.splice(layers.indexOf(layer), 1);
      if (layers.length === 0) window.removeEventListener("keydown", onKey, true);
      if (covers) covering -= 1;
    };
  }, [active, covers, dialog, overlay]);
}
