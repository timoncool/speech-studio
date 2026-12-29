import { ApiError } from "./api";
import type { BookRemoval } from "./speech";

export function renderRemovals(clean: string, removals: BookRemoval[], selected: readonly string[]): string {
  const chars = Array.from(clean);
  const ids = new Set<string>();
  for (const removal of removals) {
    if (!removal || typeof removal.id !== "string" || !removal.id || ids.has(removal.id)
      || (removal.kind !== "note" && removal.kind !== "link")
      || !Number.isSafeInteger(removal.offset) || removal.offset < 0 || removal.offset > chars.length
      || !Number.isSafeInteger(removal.order) || removal.order < 0
      || typeof removal.text !== "string" || typeof removal.before !== "string" || typeof removal.after !== "string") {
      throw new ApiError("invalid_response", "removals");
    }
    ids.add(removal.id);
  }
  const wanted = new Set(selected);
  const ordered = removals.filter((removal) => wanted.has(removal.id))
    .slice().sort((a, b) => a.offset - b.offset || a.order - b.order);
  let result = "";
  let at = 0;
  for (const removal of ordered) {
    result += chars.slice(at, removal.offset).join("") + removal.text;
    at = removal.offset;
  }
  return result + chars.slice(at).join("");
}
