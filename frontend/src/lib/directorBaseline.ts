import { ApiError, getCoded, sendCoded } from "./api";

export type Baseline = {
  id: string; chapter: string; name: string; snapshot: string; baseline_revision: number;
};
export type Catalog = { revision: number; snapshot: string; baselines: Baseline[] };
type Side = {
  index: number; source: "available" | "missing" | "changed" | "unavailable"; wpm: number | null;
};
type Interval = [number, number];
export type Comparison = {
  baseline: Baseline; snapshot: string; revision: number;
  moves: { before: Interval; after: Interval }[];
  blocks: {
    id: string; kind: "added" | "removed" | "changed" | "moved" | "unchanged";
    moved: boolean; before: Side | null; after: Side | null;
  }[];
};

const path = (pid: string) => `/projects/${pid}/director/baselines`;

export async function listBaselines(pid: string, chapter: string) {
  const catalog = await getCoded<Catalog>(`${path(pid)}?chapter=${encodeURIComponent(chapter)}`);
  if (!catalog.snapshot || !Number.isSafeInteger(catalog.revision) ||
      !catalog.baselines.every(item => item.chapter === chapter && item.id && Number.isSafeInteger(item.baseline_revision))) {
    throw new ApiError("invalid_response", "baselines");
  }
  return catalog;
}

export function saveBaseline(pid: string, chapter: string, name: string, catalog: Catalog, replace?: Baseline) {
  const body = { chapter, name, snapshot: catalog.snapshot, revision: catalog.revision };
  type Saved = { baseline: Baseline; revision: number };
  return replace
    ? sendCoded<Saved>("PUT", `${path(pid)}/${encodeURIComponent(replace.id)}`, {
        ...body, baseline_revision: replace.baseline_revision,
      })
    : sendCoded<Saved>("POST", path(pid), body);
}

export async function compareBaseline(pid: string, selected: Baseline, catalog: Catalog) {
  const result = await sendCoded<Comparison>("POST", `${path(pid)}/${encodeURIComponent(selected.id)}/compare`, {
    chapter: selected.chapter, snapshot: catalog.snapshot,
  });
  if (result.snapshot !== catalog.snapshot || result.revision !== catalog.revision ||
      result.baseline.id !== selected.id || result.baseline.chapter !== selected.chapter ||
      result.baseline.baseline_revision !== selected.baseline_revision) {
    throw new ApiError("baseline_changed", "");
  }
  return result;
}
