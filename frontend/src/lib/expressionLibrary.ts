import { sourceOffsets, type EngineCaps } from "./speech";

export type Expression = {
  category: string;
  value: string;
  key: string;
  open: string;
  close: string;
  place: "scope" | "sentence" | "glued" | "inline";
};

export function expressions(caps: Pick<EngineCaps, "id" | "tag_format" | "tags" | "sentence_tags" | "glued_tags">): Expression[] {
  return caps.tags.flatMap(([category, values]) => values.map((value): Expression => {
    const scope = category === "scope";
    const sentence = caps.sentence_tags.includes(category) || caps.sentence_tags.includes(value);
    const open = scope ? "<" + value + ">" : caps.tag_format.replace(/\{(category|value)\}/g,
      (_, field) => field === "category" ? category : value);
    return {
      category, value, open, close: scope ? "</" + value + ">" : "",
      key: JSON.stringify([caps.id, category, value, open]),
      place: scope ? "scope" : sentence ? "sentence" : caps.glued_tags.includes(category) ? "glued" : "inline",
    };
  })).filter(tag => tag.open && (tag.close || caps.tag_format.includes("{value}")));
}

export function filterExpressions(tags: Expression[], category: string, query: string, favorites: ReadonlySet<string> | null,
  label: (key: string) => string, description?: (tag: Expression) => string) {
  const search = query.trim().toLowerCase();
  return tags.filter(tag => (!category || category === tag.category) && (!favorites || favorites.has(tag.key))
    && (!search || [tag.category, tag.value, tag.open, tag.close, label(tag.category), label(tag.value)]
      .some(field => field.toLowerCase().includes(search)) || description?.(tag).toLowerCase().includes(search)));
}

export function leadingEmotion(tags: Expression[], text: string, value: string) {
  const emotions = tags.filter(tag => tag.category === "emotion");
  const start = text.length - text.trimStart().length;
  const old = emotions.find(tag => text.startsWith(tag.open, start));
  const next = emotions.find(tag => tag.value === value);
  if (value === "-" ? !old : !next) return null;
  return text.slice(0, start) + (value === "-" ? "" : next!.open) + text.slice(start + (old?.open.length ?? 0));
}

type Occurrence = { tag: Expression; start: number; end: number };

export function occurrences(text: string, tags: Expression[]) {
  const result: Occurrence[] = [];
  const stack: Occurrence[] = [];
  const ordered = [...tags].sort((a, b) => b.open.length - a.open.length);
  for (let at = 0; at < text.length;) {
    const pair = stack.at(-1);
    if (pair && text.startsWith(pair.tag.close, at)) {
      at += pair.tag.close.length;
      stack.pop();
      result.push({ ...pair, end: at });
      continue;
    }
    const tag = ordered.find(item => text.startsWith(item.open, at));
    if (!tag) { at++; continue; }
    const start = at;
    at += tag.open.length;
    (tag.close ? stack : result).push({ tag, start, end: at });
  }
  return result.sort((a, b) => a.start - b.start);
}

export function changeOccurrence(text: string, { tag, start, end }: Occurrence, replacement: Expression | null) {
  const body = text.slice(start + tag.open.length, end - tag.close.length);
  const open = replacement?.open ?? "";
  const close = replacement?.close ?? "";
  const from = start + open.length;
  return { text: text.slice(0, start) + open + body + close + text.slice(end), from, to: from + body.length };
}

export function insertExpression(text: string, from: number, to: number, tag: Expression, beginning: boolean) {
  const visible = text.replace(/\r\n?/g, "\n");
  const [start, end] = sourceOffsets(text, visible, from, to);
  if (tag.close) {
    if (!text.slice(start, end).trim()) return null;
    return {
      text: text.slice(0, start) + tag.open + text.slice(start, end) + tag.close + text.slice(end),
      from: start + tag.open.length, to: end + tag.open.length,
    };
  }
  let at = beginning ? 0 : start;
  if (!beginning && tag.place === "sentence") {
    at = 0;
    for (const match of text.slice(0, start).matchAll(/[.!?…]+["»”)]*\s+|[\r\n]+/g)) at = match.index + match[0].length;
  }
  const left = text.slice(0, at);
  const right = text.slice(at);
  const prefix = left && !/[\s>\]]$/.test(left) ? " " : "";
  const suffix = tag.place === "inline" && right && !/^\s/.test(right) ? " " : "";
  const addition = prefix + tag.open + suffix;
  return { text: left + addition + right, from: start + addition.length, to: end + addition.length };
}

export function expressionEdit<T>(write: (change: (draft: T) => T, from?: T, separate?: boolean) => void, change: (draft: T) => T) {
  write(change, undefined, true);
}
