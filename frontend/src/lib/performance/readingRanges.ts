import { textareaSourceRange } from "../textareaSource";
import { fromSelection, toSelection, type Focus } from "./ranges";

export function readingSelection(text: string, value: string, start: number, end: number): Focus {
  return fromSelection(text, ...textareaSourceRange(text, value, start, end));
}

export function insertReadingRange<T extends Focus>(text: string, saved: readonly T[], next: T): T[] {
  const sorted = [...saved, next].sort((a, b) => a.from - b.from);
  let previousEnd = 0;
  for (const range of sorted) {
    toSelection(text, range);
    if (range.from < previousEnd) throw new RangeError("overlap");
    previousEnd = range.to;
  }
  return sorted;
}
