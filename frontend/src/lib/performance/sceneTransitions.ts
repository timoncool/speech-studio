import type { ActingEditor } from "./editor";
import type { StyleRequest } from "./roleStyles";

export const actions = ["hide", "persuade", "interrupt", "ask", "exclaim"] as const;
export type Action = typeof actions[number];
export type Mode = "reset" | "carry" | "suggest" | { start: { mood: string; action: Action; strength: number; steps: number } };
export type Target = { chapter: string; scene: string; role: string; block: string };
type State = {
  mood: string | null; style: string | null; origin: string | null;
  step: { action: Action; number: number; steps: number; strength: number } | null;
};
export type Reason = "protected" | "unknown" | "hidden" | "manual" | "inapplicable" | "unavailable";
type Row = { block: string; reason: Reason | null; state: State | null };
type Undo = { target: Target; undo_operation: string };
export type Listing = {
  role: string; chapter: string | null; chapters: { id: string; title: string }[];
  scenes: { id: string; first: string; last: string; reset: boolean; rows: Row[] }[];
  undo: Undo | null;
};
export type Plan = { target: Target } & (
  | { plan_id: null; reason: Reason }
  | { plan_id: string; rows: { block: string; before: State; after: State }[]; losses: [string, string][] }
);
type Command = { list: Pick<Listing, "role" | "chapter"> }
  | { preview: { target: Target; mode: Mode } }
  | { apply: { target: Target; plan_id: string; confirmed: true } }
  | { undo: Undo & { confirmed: true } };
export type SceneRequest = Omit<StyleRequest, "action"> & { action: { scene: Command } };

export function availability(editor: ActingEditor, role: string, row: Row): Reason | null {
  if (row.reason !== null) return row.reason;
  const scope = editor.scopes.get(row.block);
  if (!scope || scope.role !== role) return "unknown";
  if (scope.source === "off" || scope.styleRevision) return "protected";
  return row.state ? null : "inapplicable";
}

function same(a: Target, b: Target) {
  return a.chapter === b.chapter && a.scene === b.scene && a.role === b.role && a.block === b.block;
}

export async function sceneRequest(editor: ActingEditor, command: Command) {
  const { style, revision } = editor;
  const target = "list" in command ? null : "preview" in command ? command.preview.target
    : "apply" in command ? command.apply.target : command.undo.target;
  if (!style?.current() || !Number.isSafeInteger(revision)
    || target && editor.scopes.get(target.block)?.role !== target.role) throw Error("stale_source");
  const send = style.request as (body: SceneRequest | StyleRequest) => Promise<unknown>;
  const reply = await send({ request_id: crypto.randomUUID(), expected_revision: revision, action: { scene: command } }) as {
    rev: number; target: Target; plan_id?: string; undone?: boolean; undo_operation?: string;
  };
  const invalid = Error("acting_response");
  if (!style.current() || editor.revision !== revision || !reply || target && !same(reply.target, target)) throw invalid;
  if ("apply" in command || "undo" in command) {
    if (reply.rev !== revision + 1 || !Number.isSafeInteger(reply.rev) || reply.undone !== ("undo" in command)
      || typeof reply.undo_operation !== "string" || !reply.undo_operation
      || ("apply" in command ? reply.plan_id !== command.apply.plan_id : reply.undo_operation !== command.undo.undo_operation)) throw invalid;
    style.refresh(reply.rev);
    return;
  }
  if (reply.rev !== revision) throw invalid;
  if ("list" in command) {
    const listing = reply as unknown as Listing;
    if (listing.role !== command.list.role || listing.chapter !== command.list.chapter
      || !Array.isArray(listing.chapters) || !Array.isArray(listing.scenes)
      || listing.scenes.some(s => !Array.isArray(s.rows))
      || listing.undo && (!listing.undo.undo_operation || listing.undo.target.role !== listing.role
        || listing.undo.target.chapter !== listing.chapter || !listing.scenes.some(s => s.id === listing.undo?.target.scene
          && s.rows.some(r => r.block === listing.undo?.target.block)))) throw invalid;
    return listing;
  }
  const plan = reply as unknown as Plan;
  if (plan.plan_id === null ? !plan.reason : !plan.plan_id || !Array.isArray(plan.losses)
    || !Array.isArray(plan.rows) || !plan.rows.some(r => r.block === target?.block)
    || plan.rows.some(r => !r.before || !r.after || editor.scopes.get(r.block)?.role !== target?.role)) throw invalid;
  return plan;
}
