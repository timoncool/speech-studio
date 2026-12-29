import type { DictEntry } from "./speech";

export const PAGE_SIZE = 50;

export function dictionaryPage(matches: readonly DictEntry[], requested: number) {
  const pages = Math.max(1, Math.ceil(matches.length / PAGE_SIZE));
  const page = Math.max(1, Math.min(requested, pages));
  const offset = (page - 1) * PAGE_SIZE;
  return { page, pages, offset, rows: matches.slice(offset, offset + PAGE_SIZE) };
}
