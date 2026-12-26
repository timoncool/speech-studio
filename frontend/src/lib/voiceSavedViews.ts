import { DURATIONS, NO_FILTER, type VoiceFilter } from "./voiceFilter";

export const VIEW_KEY = "speech.voiceViews.v1";
export type VoiceView = { id: string; name: string; filter: VoiceFilter };
export type ViewState = {
  views: VoiceView[];
  errorCode?: "read" | "invalid" | "version" | "write" | "duplicate" | "changed" | "required";
};

export const viewName = (name: string) => name.trim().replace(/\s+/gu, " ");

function record(value: unknown, size: number): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value) && Object.keys(value).length === size;
}

function validFilter(f: unknown): f is VoiceFilter {
  return record(f, Object.keys(NO_FILTER).length) &&
    typeof f.q === "string" && typeof f.lang === "string" && typeof f.source === "string" &&
    typeof f.fav === "boolean" && DURATIONS.some(seconds => seconds === f.minDur) &&
    (f.gender === "all" || f.gender === "male" || f.gender === "female") &&
    (f.age === "all" || f.age === "adult" || f.age === "child") &&
    (f.sort === "name" || f.sort === "duration" || f.sort === "young") &&
    (f.transcript === "any" || f.transcript === "with" || f.transcript === "without");
}

export function readViews(): ViewState {
  let raw;
  try {
    raw = localStorage.getItem(VIEW_KEY);
  } catch {
    return { views: [], errorCode: "read" };
  }
  if (raw === null) return { views: [] };
  const invalid: ViewState = { views: [], errorCode: "invalid" };
  let data: unknown;
  try {
    data = JSON.parse(raw);
  } catch {
    return invalid;
  }
  if (!record(data, 2)) return invalid;
  if (data.version !== 1) return { views: [], errorCode: "version" };
  if (!Array.isArray(data.views)) return invalid;
  const views: VoiceView[] = [];
  const ids = new Set<string>();
  const names = new Set<string>();
  for (const item of data.views) {
    if (!record(item, 3)) return invalid;
    const { id, name, filter } = item;
    if (typeof id !== "string" || !/^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i.test(id) || ids.has(id) ||
        typeof name !== "string" || !name || name !== viewName(name) || names.has(name.toLowerCase()) ||
        !validFilter(filter)) return invalid;
    ids.add(id);
    names.add(name.toLowerCase());
    views.push({ id, name, filter });
  }
  return { views };
}

type Change = { type: "create"; name: string; filter: VoiceFilter }
  | { type: "rename"; name: string; id: string }
  | { type: "delete"; id: string };

export function changeViews(change: Change): ViewState {
  const state = readViews();
  if (state.errorCode) return state;
  const { views } = state;
  if (change.type !== "create" && !views.some(view => view.id === change.id)) return { views, errorCode: "changed" };
  let next: VoiceView[];
  if (change.type === "delete") {
    next = views.filter(view => view.id !== change.id);
  } else {
    const name = viewName(change.name);
    if (!name) return { views, errorCode: "required" };
    if (views.some(view => view.name.toLowerCase() === name.toLowerCase() &&
        (change.type === "create" || view.id !== change.id))) return { views, errorCode: "duplicate" };
    if (change.type === "create") {
      if (!validFilter(change.filter)) return { views, errorCode: "invalid" };
      next = [...views, { id: crypto.randomUUID(), name, filter: { ...change.filter } }];
    } else {
      next = views.map(view => view.id === change.id ? { ...view, name } : view);
    }
  }
  try {
    localStorage.setItem(VIEW_KEY, JSON.stringify({ version: 1, views: next }));
    return { views: next };
  } catch {
    return { views, errorCode: "write" };
  }
}
