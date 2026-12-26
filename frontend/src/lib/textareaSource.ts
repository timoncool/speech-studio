import { sourceOffsets } from "./speech";

export function textareaText(literal: string): string {
  return literal.replace(/\r\n?/g, "\n");
}

export function textareaSourceRange(text: string, value: string, start: number, end: number): [number, number] {
  if (value !== textareaText(text)) throw new RangeError("stale_source");
  if (!Number.isInteger(start) || !Number.isInteger(end) || start < 0 || start > end || end > value.length) {
    throw new RangeError("invalid_range");
  }
  if (/\p{Surrogate}/u.test(value)) throw new RangeError("invalid_scalar");
  // sourceOffsets counts code points in each prefix, so a split pair would round up.
  for (const offset of [start, end]) {
    const unit = value.charCodeAt(offset);
    if (unit >= 0xdc00 && unit <= 0xdfff) throw new RangeError("ambiguous_range");
  }
  return sourceOffsets(text, value, start, end);
}
