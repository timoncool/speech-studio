import type { DictEntry } from "./speech";

export const PAGE_SIZE = 50;

export function dictionaryPage(matches: readonly DictEntry[], requested: number) {
  const pages = Math.max(1, Math.ceil(matches.length / PAGE_SIZE));
  const page = Math.max(1, Math.min(requested, pages));
  const offset = (page - 1) * PAGE_SIZE;
  return { page, pages, offset, rows: matches.slice(offset, offset + PAGE_SIZE) };
}

export type ReviewFilter = "all" | "none" | "approved" | "fix";

/** Normalize once per immutable draft, and narrow incrementally while the query is extended. */
export function createDictionarySearch() {
  let indexed: readonly DictEntry[] | null = null;
  let lowercase: { find: string; say: string }[] = [];
  let previous: { query: string; review: ReviewFilter; indices: number[] } | null = null;
  return (entries: readonly DictEntry[], text: string, review: ReviewFilter): readonly DictEntry[] => {
    const query = text.trim().toLowerCase();
    if (indexed !== entries) { indexed = entries; lowercase = []; previous = null; }
    if (!query && review === "all") { previous = null; return entries; }
    if (query && !lowercase.length) lowercase = entries.map(entry => ({ find: entry.find.toLowerCase(), say: entry.say.toLowerCase() }));
    const candidates = previous && previous.review === review && previous.query && query.startsWith(previous.query)
      ? previous.indices
      : null;
    const indices: number[] = [];
    const matches: DictEntry[] = [];
    const count = candidates ? candidates.length : entries.length;
    for (let i = 0; i < count; i++) {
      const index = candidates ? candidates[i] : i;
      const entry = entries[index];
      if (review !== "all" && (entry.review || "none") !== review) continue;
      if (query && !lowercase[index].find.includes(query) && !lowercase[index].say.includes(query)) continue;
      indices.push(index); matches.push(entry);
    }
    previous = { query, review, indices };
    return matches;
  };
}

export function dictionaryReviewCounts(entries: readonly DictEntry[]) {
  const counts = { all: entries.length, none: 0, approved: 0, fix: 0 };
  for (const entry of entries) {
    const review = entry.review || "none";
    if (review === "none" || review === "approved" || review === "fix") counts[review]++;
  }
  return counts;
}
