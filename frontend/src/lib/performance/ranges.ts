import { charOffset } from "../speech";

export type Focus = { from: number; to: number; expected: string };

const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" });

function checkRange(start: number, end: number, length: number) {
  if (!Number.isInteger(start) || !Number.isInteger(end) || start < 0 || start >= end || end > length) {
    throw new RangeError("invalid_range");
  }
}

export function checkBoundaries(text: string, start: number, end: number) {
  if (/\p{Surrogate}/u.test(text)) throw new RangeError("invalid_scalar");
  const segments = graphemes.segment(text);
  if ((start !== text.length && segments.containing(start)?.index !== start)
    || (end !== text.length && segments.containing(end)?.index !== end)) {
    throw new RangeError("ambiguous_range");
  }
}

export function fromSelection(text: string, start: number, end: number): Focus {
  checkRange(start, end, text.length);
  checkBoundaries(text, start, end);
  return { from: charOffset(text, start), to: charOffset(text, end), expected: text.slice(start, end) };
}

export function toSelection(text: string, { from, to, expected }: Focus): [number, number] {
  const scalars = Array.from(text);
  checkRange(from, to, scalars.length);
  const start = scalars.slice(0, from).join("").length;
  const selected = scalars.slice(from, to).join("");
  const end = start + selected.length;
  checkBoundaries(text, start, end);
  if (/\p{Surrogate}/u.test(expected)) throw new RangeError("invalid_scalar");
  if (selected !== expected) throw new RangeError("stale_source");
  return [start, end];
}
