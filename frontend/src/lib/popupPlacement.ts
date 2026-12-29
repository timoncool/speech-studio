import { currentUiZoom, UI_SCALE_EVENT } from "./uiScale";

const MARGIN = 8;

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value));
}

function popupBounds(anchor: HTMLElement, gap: number) {
  const rect = anchor.getBoundingClientRect();
  const zoom = currentUiZoom();
  const width = window.innerWidth / zoom;
  const height = window.innerHeight / zoom;
  const marginX = Math.min(MARGIN, width / 2);
  const marginY = Math.min(MARGIN, height / 2);
  const anchorTop = rect.top / zoom;
  const top = clamp(rect.bottom / zoom + gap, marginY, height - marginY);
  const bottom = clamp(height - anchorTop + gap, marginY, height - marginY);
  return {
    anchorTop, anchorLeft: rect.left / zoom, anchorWidth: rect.width / zoom,
    marginX, right: width - marginX, maxWidth: width - 2 * marginX,
    top, bottom, above: height - marginY - bottom, below: height - marginY - top,
  };
}

export function listPlacement(anchor: HTMLElement) {
  const bounds = popupBounds(anchor, 4);
  const width = Math.min(bounds.maxWidth, Math.max(200, bounds.anchorWidth));
  const left = clamp(bounds.anchorLeft, bounds.marginX, bounds.right - width);
  const below = bounds.below >= Math.min(160, bounds.above);
  return {
    left, width,
    top: below ? bounds.top : undefined,
    bottom: below ? undefined : bounds.bottom,
    maxHeight: Math.min(288, below ? bounds.below : bounds.above),
  };
}

export function tipPlacement(anchor: HTMLElement, tip: HTMLElement) {
  const bounds = popupBounds(anchor, 6);
  const width = Math.min(280, bounds.maxWidth);
  const centered = bounds.anchorLeft + (bounds.anchorWidth - width) / 2;
  const left = clamp(centered, bounds.marginX, bounds.right - width);
  // Measure after wrapping. These layout metrics are already in CSS pixels, even during the pop animation.
  tip.style.width = `${width}px`;
  const height = tip.offsetHeight + Math.max(0, tip.scrollHeight - tip.clientHeight);
  const above = height <= Math.min(bounds.above, bounds.below)
    ? bounds.anchorTop > 140
    : bounds.above > bounds.below;
  const maxHeight = above ? bounds.above : bounds.below;
  return {
    left, width, maxHeight,
    top: above ? undefined : bounds.top,
    bottom: above ? bounds.bottom : undefined,
    scrollable: height > maxHeight,
  };
}

export function watchPopup(anchor: HTMLElement, measure: () => void) {
  const scroll = (event: Event) => {
    // Scrolling the list itself must not reset it to the active option.
    if (!(event.target instanceof Element) || event.target.contains(anchor)) measure();
  };
  measure();
  window.addEventListener("resize", measure);
  window.addEventListener("scroll", scroll, true);
  window.addEventListener(UI_SCALE_EVENT, measure);
  return () => {
    window.removeEventListener("resize", measure);
    window.removeEventListener("scroll", scroll, true);
    window.removeEventListener(UI_SCALE_EVENT, measure);
  };
}
