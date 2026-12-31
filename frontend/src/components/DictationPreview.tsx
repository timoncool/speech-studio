import { useLayoutEffect, useRef, useState, type RefObject } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import type { DictationDraft } from "../lib/blockDictation";
import { listPlacement, watchPopup } from "../lib/popupPlacement";

function DraftText({ draft }: { draft: DictationDraft }) {
  const segmented = draft.committed !== undefined || draft.open !== undefined || draft.tail !== undefined;
  return segmented ? <><span>{draft.committed}</span>
    <span className="underline decoration-dotted underline-offset-2">{draft.open}</span>
    <span className="italic text-[var(--color-muted)]">{draft.tail}</span></>
    : <span className="italic text-[var(--color-muted)]">{draft.text}</span>;
}

/** Paint the hypothesis at the caret without changing the controlled value, selection
 * or undo history. The original field stays the sole accessible, editable source. */
export function InFieldPreview({ area, draft, text, start, end, placeholder }: {
  area: RefObject<HTMLTextAreaElement | null>; draft: DictationDraft | null;
  text: string; start: number; end: number; placeholder: string;
}) {
  const { t } = useTranslation();
  const mirror = useRef<HTMLSpanElement>(null);
  const cursor = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const input = area.current;
    const layer = mirror.current;
    if (!input || !layer) return;
    const sync = () => {
      const style = getComputedStyle(input);
      for (const key of ["font-family", "font-size", "font-weight", "line-height", "letter-spacing",
        "text-align", "direction", "tab-size", "color", "padding-top", "padding-bottom", "padding-left",
        "border-top-width", "border-left-width", "border-right-width", "border-bottom-width"]) {
        layer.style.setProperty(key, style.getPropertyValue(key));
      }
      layer.style.paddingRight = `calc(${style.paddingRight} + var(--dictation-gutter, 0px))`;
      layer.scrollTop = input.scrollTop;
      revealCursor();
    };
    sync();
    const scroll = () => { layer.scrollTop = input.scrollTop; };
    input.addEventListener("scroll", scroll);
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(sync);
    observer?.observe(input);
    return () => {
      input.removeEventListener("scroll", scroll);
      observer?.disconnect();
    };
  }, [area]);
  function revealCursor() {
    const layer = mirror.current;
    const caret = cursor.current;
    if (!layer || !caret) return;
    const bottom = caret.offsetTop + caret.offsetHeight + 4;
    if (bottom > layer.scrollTop + layer.clientHeight) layer.scrollTop = bottom - layer.clientHeight;
    if (caret.offsetTop < layer.scrollTop) layer.scrollTop = Math.max(0, caret.offsetTop - 4);
  }
  useLayoutEffect(revealCursor, [draft?.text]);
  return <span ref={mirror} data-mcp-secret="" className="dictation-overlay">
    <span aria-hidden="true">{text.slice(0, start)}</span>
    {draft?.text ? <span role="region" aria-label={t("dictationPreview.label")} aria-live="off"><DraftText draft={draft} /></span>
      : <span aria-hidden="true" className={text ? undefined : "text-[var(--color-muted)]"}>{text ? text.slice(start, end) : placeholder}</span>}
    <span aria-hidden="true"><span ref={cursor}>{"\u200b"}</span>{text.slice(end)}</span>
  </span>;
}

/** A server snapshot, not an insertion into the user's field. No live region: the text can change five times a second. */
export default function DictationPreview({ draft, anchor, popup }: {
  draft: DictationDraft; anchor?: RefObject<HTMLElement | null>; popup?: RefObject<HTMLSpanElement | null>;
}) {
  const { t } = useTranslation();
  const [place, setPlace] = useState<ReturnType<typeof listPlacement> | null>(null);
  useLayoutEffect(() => {
    const target = anchor?.current;
    if (!target) return;
    return watchPopup(target, () => setPlace(listPlacement(target)));
  }, [anchor]);
  const local = useRef<HTMLSpanElement>(null);
  const region = popup ?? local;
  const follow = useRef(true);
  useLayoutEffect(() => {
    const node = region.current;
    if (node && follow.current && node.scrollHeight > node.clientHeight) {
      node.scrollTo({ top: node.scrollHeight, behavior: "instant" });
    }
  }, [region, draft.text, place]);
  const content = <span ref={region} data-mcp-secret="" role="region" aria-live="off" aria-label={t("dictationPreview.label")} tabIndex={0}
    onScroll={({ currentTarget: node }) => {
      follow.current = node.scrollHeight - node.scrollTop - node.clientHeight < 12;
    }}
    onKeyDown={event => { if (event.key !== "Escape") event.stopPropagation(); }}
    style={anchor ? { ...place, visibility: place ? "visible" : "hidden" } : undefined}
    className={(anchor ? "fixed z-[90] rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-2 shadow-xl " : "rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] p-2 ") + "block min-w-0 max-h-28 overflow-y-auto whitespace-pre-wrap wrap-anywhere text-[12px] text-[var(--color-text)]"}>
    <DraftText draft={draft} />
  </span>;
  return anchor ? createPortal(content, document.body) : content;
}
