import type { ReactNode } from "react";
import { currentIpa, type IpaTarget, type IpaView } from "../../lib/ipaAnnotations";
import { toSelection } from "../../lib/performance/ranges";

export default function IpaReadingText({ target, view }: { target: IpaTarget; view: IpaView | null }) {
  const parts: ReactNode[] = [];
  let cursor = 0;
  if (view && currentIpa(target, view)) {
    for (const note of view.entries) {
      const [start, end] = toSelection(target.text, note.source);
      parts.push(target.text.slice(cursor, start));
      parts.push(
        <ruby key={note.id} className="[ruby-position:over]">{target.text.slice(start, end)}<rt
          aria-hidden="true" className="select-none text-[0.75em] text-[var(--color-accent)]"
        >{note.ipa}</rt></ruby>,
      );
      cursor = end;
    }
  }
  parts.push(target.text.slice(cursor));
  return <span data-mcp-pronunciation="" className="whitespace-pre-wrap break-words leading-loose">{parts}</span>;
}
