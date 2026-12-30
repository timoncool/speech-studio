import type { CharacterProfile, LanguagePlan, PerformanceSample, StyleRevision } from "./types";

export type SavedRoleManners = {
  profile: Pick<CharacterProfile, "id" | "moods"> & { defaultStyleRev: string | null };
  styles: Pick<StyleRevision, "id" | "rev" | "name" | "purpose">[];
  samples: (Pick<PerformanceSample, "id" | "rev" | "purpose" | "consent" | "storage" | "availability" | "sampleLang">
    & { available: boolean })[];
};

export function roleMannerChoices({ profile, styles }: SavedRoleManners) {
  const bindings: [string | null, string][] = Object.entries(profile.moods);
  if (profile.defaultStyleRev) bindings.unshift([null, profile.defaultStyleRev]);
  return bindings.map(([mood, styleRev]) => ({
    mood, styleRev,
    style: styles.find(s => s.purpose === "style" && `${s.id}@${s.rev}` === styleRev),
  }));
}

export type Role = { character_id: string; default: string | null; moods: Record<string, string> };
export type StyleTarget = { character_id: string; target: "default" | { mood: { mood_id: string; name: string } } | { block: { block_id: string } } };
type Parameters = { name: string; axes: Record<string, number> };
export type CopyDraft = { style_rev: string; change: { copy: Parameters } };
export type Proposal = StyleTarget & (CopyDraft | { style_rev: string; change: "bind" | { edit: Parameters } });
export type Catalog = {
  rev: number; roles: Role[]; undo_operation: string | null;
  styles: { style_rev: string; name: string; axes: string[]; sample_lang: string }[];
};
export type Preview = {
  rev: number; plan_id: string | null; proposal: Proposal; losses: string[]; frozen: string[];
  scope: {
    changed: string[]; skipped: string[]; protected: string[]; constraints: string[];
    reasons: Record<string, string>; languages: Record<string, LanguagePlan | null>;
    sources: Record<string, string | null>;
  };
  diagnostics: Record<string, { constraints: string[] }>;
};
type Action = "list" | { preview: Proposal }
  | { create_role: { block_id: string; speaker: string; confirmed: true } }
  | { apply: { plan_id: string; confirmed: true; changed: string[]; losses: string[] } }
  | { undo: { undo_operation: string; confirmed: true } };

export type StyleRequest = { request_id: string; expected_revision: number; action: Action };
export type StyleProvider = {
  request: (body: StyleRequest) => Promise<unknown>;
  current: () => boolean;
  refresh: (revision: number) => void;
  styles: readonly StyleRevision[];
};

export function parameters(style: StyleRevision): Parameters {
  return { name: style.name, axes: Object.fromEntries(Object.entries(style.features).map(([axis, value]) => [axis, value.low])) };
}

export async function requestStyle(provider: StyleProvider, revision: number, action: Action) {
  if (!provider.current()) throw Error("stale_source");
  const reply = await provider.request({ request_id: crypto.randomUUID(), expected_revision: revision, action });
  if (!reply || typeof reply !== "object" || !("rev" in reply) || typeof reply.rev !== "number") throw Error("acting_response");
  if (action !== "list" && "create_role" in action) {
    if (!provider.current() || !Number.isSafeInteger(reply.rev) || reply.rev !== revision + 1
      || !("character_id" in reply) || typeof reply.character_id !== "string" || !reply.character_id.trim()) throw Error("acting_response");
    provider.refresh(reply.rev);
  } else if (action !== "list" && ("undo" in action || "apply" in action)) {
    if (!Number.isSafeInteger(reply.rev) || reply.rev <= revision || !("undone" in reply) || reply.undone !== ("undo" in action)) throw Error("acting_response");
    provider.refresh(reply.rev);
  } else if (!provider.current() || reply.rev !== revision) throw Error("stale_source");
  return reply;
}

export function checkedCatalog(reply: unknown) {
  const catalog = reply as Catalog;
  if (!Array.isArray(catalog.roles) || !Array.isArray(catalog.styles)
    || (catalog.undo_operation !== null && (typeof catalog.undo_operation !== "string" || !catalog.undo_operation))) throw Error("acting_response");
  return catalog;
}
