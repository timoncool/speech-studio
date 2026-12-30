import { useLayoutEffect, useRef, useState, type RefObject } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import type { DictationDraft } from "../lib/blockDictation";
import { listPlacement, watchPopup } from "../lib/popupPlacement";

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
  const segmented = draft.committed !== undefined || draft.open !== undefined || draft.tail !== undefined;
  const content = <span ref={region} data-mcp-secret="" role="region" aria-live="off" aria-label={t("dictationPreview.label")} tabIndex={0}
    onScroll={({ currentTarget: node }) => {
      follow.current = node.scrollHeight - node.scrollTop - node.clientHeight < 12;
    }}
    onKeyDown={event => { if (event.key !== "Escape") event.stopPropagation(); }}
    style={anchor ? { ...place, visibility: place ? "visible" : "hidden" } : undefined}
    className={(anchor ? "fixed z-[90] rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-2 shadow-xl " : "rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] p-2 ") + "block min-w-0 max-h-28 overflow-y-auto whitespace-pre-wrap wrap-anywhere text-[12px] text-[var(--color-text)]"}>
    {segmented ? <><span>{draft.committed}</span><span className="underline decoration-dotted underline-offset-2">{draft.open}</span><span className="italic text-[var(--color-muted)]">{draft.tail}</span></>
      : <span className="italic text-[var(--color-muted)]">{draft.text}</span>}
  </span>;
  return anchor ? createPortal(content, document.body) : content;
}
