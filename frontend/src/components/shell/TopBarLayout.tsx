import { useCompactHeader } from "../../lib/compactHeader";
import { useLayoutEffect, useRef, useState } from "react";
import { UI_SCALE_EVENT } from "../../lib/uiScale";
import type { Mode } from "../../store";

export function canStartFresh(mode: Mode) {
  return mode === "talk" || document.querySelector("main[data-mcp-page]") !== null;
}

export function useCanStartFresh(mode: Mode, ready: boolean) {
  const [available, setAvailable] = useState(false);
  useLayoutEffect(() => {
    const sync = () => setAvailable(ready && canStartFresh(mode));
    sync();
    if (!ready || mode === "talk") return;
    // Both editors mark their main, while their home pages and loading screens do not.
    const observer = new MutationObserver(sync);
    observer.observe(document.body, { childList: true, subtree: true, attributeFilter: ["data-mcp-page"] });
    return () => observer.disconnect();
  }, [mode, ready]);
  return available;
}

export function useTopBarLayout(language: string, ready: boolean, assistant: boolean) {
  const iconsOnly = useCompactHeader();
  const menu = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const [compact, setCompact] = useState(true);
  const [open, setOpen] = useState(false);
  const moveFocus = useRef(false);

  useLayoutEffect(() => {
    const strip = menu.current!.parentElement!;
    const origins = new Map<Node, HTMLElement>();
    // WhatsNew owns its dialog; the other layers are siblings of the strip.
    const layers = new MutationObserver((changes) => {
      for (const change of changes) {
        for (const node of change.removedNodes) {
          const origin = origins.get(node);
          if (origin && document.activeElement === document.body) {
            const available = origin.isConnected && !origin.closest("[inert]");
            const target = available ? origin : trigger.current ?? panel.current?.querySelector("button");
            target?.focus();
          }
          origins.delete(node);
        }
        for (const node of change.addedNodes) {
          if (!(node instanceof HTMLElement)) continue;
          const layer = node.tagName === "ASIDE" ? node : node.querySelector('[role="dialog"]');
          if (!layer || layer.contains(document.activeElement)) continue;
          if (document.activeElement instanceof HTMLElement) origins.set(node, document.activeElement);
          layer.querySelector<HTMLButtonElement>("button[aria-label]")?.focus({ preventScroll: true });
        }
      }
    });
    layers.observe(strip.parentElement!, { childList: true });
    layers.observe(strip, { childList: true });
    return () => layers.disconnect();
  }, []);

  useLayoutEffect(() => {
    const strip = menu.current!.parentElement!;
    const header = strip.parentElement!;
    const actions = panel.current!;
    const measure = () => {
      // Probe the real max-content row, including the portal, before paint. Both widths
      // are layout pixels. Only the final layout is observable by ResizeObserver.
      const available = header.clientWidth;
      const scroll = actions.scrollTop;
      const wasCompact = strip.dataset.fit === "compact";
      const focused = document.activeElement;
      const space = strip.querySelector<HTMLElement>("[data-new-space]");
      if (space) space.style.display = "inline-flex";
      strip.dataset.fit = iconsOnly ? "icons" : "full";
      if (strip.offsetWidth > available) strip.dataset.fit = "icons";
      const narrow = strip.dataset.fit === "icons" && strip.offsetWidth > available;
      if (space) space.style.removeProperty("display");
      if (narrow) {
        strip.dataset.fit = "compact";
        if (scroll) actions.scrollTop = scroll;
      }
      if (wasCompact !== narrow) {
        setOpen(narrow && actions.contains(focused));
        moveFocus.current = !narrow && trigger.current === focused;
        setCompact(narrow);
      }
    };
    measure();
    const sizes = new ResizeObserver(measure);
    sizes.observe(header);
    const content = new MutationObserver(measure);
    content.observe(strip, { childList: true, subtree: true, characterData: true });
    document.fonts?.addEventListener("loadingdone", measure);
    window.addEventListener("resize", measure);
    window.addEventListener(UI_SCALE_EVENT, measure);
    return () => {
      sizes.disconnect();
      content.disconnect();
      document.fonts?.removeEventListener("loadingdone", measure);
      window.removeEventListener("resize", measure);
      window.removeEventListener(UI_SCALE_EVENT, measure);
    };
  }, [language, ready, assistant, iconsOnly]);

  useLayoutEffect(() => {
    const actions = panel.current!;
    const focused = document.activeElement;
    if (open && focused && actions.contains(focused)) {
      focused.scrollIntoView({ block: "nearest" });
    } else if (moveFocus.current || open) {
      actions.querySelector("button")?.focus();
    }
    moveFocus.current = false;
  }, [compact, open]);

  return { menu, compact, trigger, panel, open, setOpen };
}
