import { sourceOffsets } from "./speech";

export function textareaText(literal: string): string {
  return literal.replace(/\r\n?/g, "\n");
}

export function pendingTextareaSource(text: string, value: string): string | null {
  const previous = textareaText(text);
  if (previous === value) return text;
  if (!text.includes("\r")) return value;
  const occurrences = new Map<string, { count: number; kept: number; separator: string; mixed: boolean }>();
  const original = text.split(/(\r\n?|\n)/);
  for (let i = 0; i < original.length - 1; i += 2) {
    const line = original[i];
    const separator = original[i + 1];
    const entry = occurrences.get(line);
    if (entry) {
      entry.count++;
      entry.mixed ||= entry.separator !== separator;
    } else {
      occurrences.set(line, { count: 1, kept: 0, separator, mixed: false });
    }
  }
  for (const line of value.split("\n").slice(0, -1)) {
    const entry = occurrences.get(line);
    if (entry) entry.kept++;
  }
  for (const { count, kept, mixed } of occurrences.values()) {
    if (mixed && kept > 0 && kept < count) return null;
  }
  const draft = editTextareaSource(text, value);
  if (previous.length === value.length) return draft;

  // A reading selection is not an edit caret. A repeated run can admit two
  // indistinguishable edits with different literal line endings.
  let suffix = 0;
  while (suffix < Math.min(previous.length, value.length)
    && previous[previous.length - suffix - 1] === value[value.length - suffix - 1]) suffix++;
  const prefix = Math.min(previous.length, value.length) - suffix;
  if (previous.slice(0, prefix) !== value.slice(0, prefix)) return draft;
  const earliest = editTextareaSource(text, value, value.length - suffix);
  return earliest === draft ? draft : null;
}

export function editTextareaSource(text: string, value: string, caret?: number): string {
  const previous = textareaText(text);
  if (previous === value) return text;
  let start = 0;
  // Reserve the suffix after the edit before matching repeated lines in the prefix.
  const suffix = value.slice(caret ?? value.length);
  const limit = caret !== undefined && previous.endsWith(suffix) ? Math.min(caret, previous.length - suffix.length) : previous.length;
  while (start < limit && previous[start] === value[start]) start++;
  if (start > 0 && previous.codePointAt(start - 1)! > 0xffff) start--;
  let end = previous.length;
  let nextEnd = value.length;
  while (end > start && nextEnd > start && previous[end - 1] === value[nextEnd - 1]) {
    end--;
    nextEnd--;
  }
  while (start > 0 && previous[start - 1] !== "\n") start--;
  // Keep the unchanged suffix outside the replacement. Without an edit caret,
  // an earlier surviving line can instead own its separator (e.g. a case edit).
  if (caret === undefined && previous[end] === "\n") {
    const oldLast = previous.slice(start, end).split("\n").at(-1)!;
    const inserted = value.slice(start, nextEnd).split("\n");
    if (oldLast && inserted.slice(0, -1).some(line => line.toLowerCase() === oldLast.toLowerCase())) {
      end++;
      nextEnd++;
    }
  }
  if (end > 0 && previous.codePointAt(end - 1)! > 0xffff) {
    end++;
    nextEnd++;
  }
  const [from, to] = textareaSourceRange(text, previous, start, end);
  const original = text.slice(from, to).split(/(\r\n?|\n)/);
  const breaks = original.filter((_, index) => index % 2 === 1);
  const lines = value.slice(start, nextEnd).split("\n");
  const separators = Array<string>(lines.length - 1).fill("\n");
  // Anchor each surviving line to its own terminator. Between anchors, pair edited
  // lines in order; only inserted lines get the textarea's LF.
  const positions = new Map<string, number[]>();
  for (let i = breaks.length - 1; i >= 0; i--) {
    const line = original[2 * i];
    const indices = positions.get(line);
    if (indices) indices.push(i);
    else positions.set(line, [i]);
  }
  let oldLine = 0;
  let newLine = 0;
  for (let i = 0; i <= separators.length; i++) {
    const indices = positions.get(lines[i]);
    while (indices?.length && indices[indices.length - 1] < oldLine) indices.pop();
    const anchor = i === separators.length ? breaks.length : indices?.pop();
    if (anchor === undefined) continue;
    while (newLine < i && oldLine < anchor) {
      separators[newLine] = breaks[oldLine];
      oldLine++;
      newLine++;
    }
    if (i < separators.length) separators[i] = breaks[anchor];
    oldLine = anchor + 1;
    newLine = i + 1;
  }
  let result = text.slice(0, from) + lines[0];
  for (let i = 1; i < lines.length; i++) {
    const separator = separators[i - 1];
    if (result.endsWith("\r") && separator === "\n") result += "\n";
    result += separator + lines[i];
  }
  const tail = text.slice(to);
  // A lone CR followed by a newly adjacent LF must still display as two breaks.
  if (result.endsWith("\r") && tail.startsWith("\n")) result += "\n";
  return result + tail;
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
