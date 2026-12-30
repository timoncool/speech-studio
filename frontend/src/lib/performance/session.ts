import { useLayoutEffect, useState, useSyncExternalStore } from "react";
import { managedTakeState, type UnlinkTransport } from "../speech";
import type { useSpeechProject } from "../useSpeechProject";
import type { ActingEditor, ActingScope } from "./editor";
import { currentWindow, ownerFor, pairChannel, subscribe } from "./transport";
import { bridgeWindow, PROJECT_CHANGED, subscribeWindow, useBridgeCommand } from "../mcpBridge";
import type { ReadingSession } from "./readingEditor";
import { createAudition } from "./managedTake";

type Installed = NonNullable<ReturnType<typeof useSpeechProject>["installed"]>;
type Discovery = {
  batchEnabled?: boolean;
  pid: string; rev: number; ttl_seconds: number; m1: boolean; m2: boolean; capture: boolean;
  blocks: { id: string; role_id: string | null }[]; roles: string[];
};

function projectScopes(pid: string, { project, revision }: Installed, response: unknown): ActingEditor {
  const data = response as Discovery;
  const invalid = new Error("acting_response");
  if (!data || data.pid !== pid || data.rev !== revision || data.ttl_seconds !== 600
    || data.m1 !== true || data.m2 !== false || typeof data.capture !== "boolean"
    || !Array.isArray(data.roles) || !Array.isArray(data.blocks)) throw invalid;
  const roles = new Set(data.roles);
  const blocks = new Map(project.chapters.flatMap(chapter => chapter.blocks.map(block => [block.id, block] as const)));
  const scopes = new Map<string, ActingScope>();
  const bindings = new Map(project.performance?.bindings?.map(binding => [binding.blockId, binding]));
  const profiles = new Map(project.performance?.characters?.map(profile => [profile.id, profile]));
  for (const { id, role_id: role } of data.blocks) {
    const block = blocks.get(id);
    if (!block || scopes.has(id) || (role !== null && (typeof role !== "string" || !role || !roles.has(role)))) throw invalid;
    const binding = bindings.get(id);
    const linkedTakes = block.takes.filter(take => managedTakeState(project, id, take.n)?.managed).map(take => take.n);
    scopes.set(id, {
      role, linkedTakes, source: binding?.mode ?? "inherit", styleRevision: binding?.styleRev,
      get line() { return this.capture?.line ?? null; },
      get lineReason() { return this.line ? undefined : "line_contract_missing" as const; },
      defaultStyleRevision: role ? profiles.get(role)?.defaultStyleRev : undefined,
      actions: linkedTakes.length ? ["unlink"] : [], reason: linkedTakes.length ? undefined : "unavailable_handler",
    });
  }
  for (const block of blocks.values()) {
    if (!block.hidden && block.text.trim() && !scopes.has(block.id)) throw invalid;
  }
  return { pid, revision, scopes };
}

type Owner = ReturnType<typeof ownerFor>;
type Session = {
  owner: Owner; installed: Installed; context: ActingEditor; unlink: UnlinkTransport;
  current: () => boolean; reading?: ReadingSession;
};

type ReviewTarget = { mode: "style" | "role" | "prosody" | "reading"; bid: string }
  | { mode: "batch"; chapter: string; selected_ids: string[] };
export type PerformanceReview = {
  id: string; session: Session; target: ReviewTarget; opened: boolean;
  decide: (open: boolean) => Promise<void>;
};
const reviews = new Map<string, PerformanceReview>();
const deliveries = new Set<string>();
const listeners = new Set<() => void>();
const subscribeReview = (listener: () => void) => {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
};
const first = () => reviews.values().next().value;
export const usePerformanceReview = () => useSyncExternalStore(subscribeReview, first);
export function dismissReview(id: string) {
  deliveries.delete(id);
  reviews.delete(id);
  for (const listener of listeners) listener();
}

function useProposals(session?: Session) {
  const stream = useSyncExternalStore(subscribeWindow, bridgeWindow);
  useLayoutEffect(() => {
    if (stream === undefined || !session?.current()) return;
    const { owner, context, current, reading, installed } = session;
    const send = owner.proposals(stream, context.revision, current);
    if (!send) return;
    const style_blocks: string[] = [];
    const prosody_blocks: string[] = [];
    const audible = new Set(installed.project.chapters.flatMap(chapter => chapter.blocks
      .filter(block => block.active && block.takes.some(take => take.n === block.active)).map(block => block.id)));
    for (const [bid, scope] of context.scopes) {
      if (!context.style?.current() || !scope.role || scope.source === "off") continue;
      style_blocks.push(bid);
      if (audible.has(bid) && scope.audition && pairChannel(context.pid, context.revision, scope.audition)) {
        prosody_blocks.push(bid);
      }
    }
    const reading_blocks = reading?.current() ? Array.from(reading.targets.keys()) : [];
    const batch = context.scopes.values().next().value?.batch?.current() === true;
    void send({ bind: { style_blocks, reading_blocks, prosody_blocks, batch } }).then(reply => {
      if (!reply || typeof reply !== "object" || !("bound" in reply) || reply.bound !== true) throw Error("acting_response");
    }).catch(() => { if (current()) console.error("proposal_bind_failed"); });
    return () => {
      for (const [id, row] of reviews) if (row.session === session) dismissReview(id);
    };
  }, [stream, session]);

  useBridgeCommand("performance_review", async args => {
    const id = args.proposal_id;
    if (typeof id !== "string" || typeof args.withdrawn !== "boolean") return;
    if (args.withdrawn) return dismissReview(id);
    if (stream === undefined || !session?.current() || reviews.has(id) || deliveries.has(id)) return;
    const valid = () => session.current() && stream === bridgeWindow();
    const send = session.owner.proposals(stream, session.context.revision, valid);
    if (!send) return;
    const proposal_id = id;
    const decide = async (open: boolean) => {
      try {
        const reply = await send(open ? { open: { proposal_id } } : { reject: { proposal_id } });
        if (!reply || typeof reply !== "object" || !("status" in reply)
          || reply.status !== (open ? "opened" : "rejected")) throw Error("acting_response");
        const row = reviews.get(id);
        if (!open || !row || !valid()) return dismissReview(id);
        reviews.set(id, { ...row, opened: true });
        for (const listener of listeners) listener();
      } catch {
        dismissReview(id);
        console.error("proposal_decision_failed");
      }
    };
    try {
      deliveries.add(id);
      const reply = await send({ deliver: { proposal_id } });
      if (!("status" in reply) || reply.status !== "delivered" || !("target" in reply) || !reply.target) {
        throw Error("acting_response");
      }
      const target = reply.target as ReviewTarget;
      if (!valid() || !deliveries.has(id)) return;
      reviews.set(id, { id, session, target, opened: false, decide });
      for (const listener of listeners) listener();
    } catch {
      console.error("proposal_delivery_failed");
    } finally {
      deliveries.delete(id);
    }
  });
}

export function useActingSession(pid: string, installed: Installed | undefined) {
  const window = useSyncExternalStore(subscribe, currentWindow);
  const [owner, setOwner] = useState<Owner>();
  const [session, setSession] = useState<Session>();
  useLayoutEffect(() => {
    if (!window) return;
    const next = ownerFor(pid, window);
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setOwner(next);
    return next.close;
  }, [pid, window]);

  useLayoutEffect(() => {
    if (!owner?.current() || !installed?.current()) return;
    const expires = Date.now() + 600_000;
    let live = true;
    const invalidate = () => {
      live = false;
      setSession(undefined);
    };
    const valid = () => live && owner.current() && Date.now() < expires;
    const timer = setTimeout(invalidate, 600_000);
    const discover = async () => {
      try {
        const response = await owner.open(installed.revision);
        if (!valid() || !installed.current()) return;
        const context = projectScopes(pid, installed, response);
        const refresh = (rev?: number) => globalThis.window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
          detail: { changed: "project", pid, rev },
        }));
        const current = () => valid() && installed.current();
        const batch = owner.batch(installed.revision, current, refresh);
        if (batch && (response as Discovery).batchEnabled === true) {
          for (const scope of context.scopes.values()) scope.batch = batch;
        }
        const { styles = [], bindings, samples } = installed.project.performance ?? {};
        context.style = owner.style(installed.revision, styles, current, refresh);
        const previous = owner.pending();
        const send = owner.audition(installed.revision, current, installed.revision);
        if ((response as Discovery).capture || (send && context.style)) {
          const byBlock = new Map(bindings?.map(binding => [binding.blockId, binding]));
          const bySample = new Map(samples?.map(sample => [sample.id, sample]));
          for (const chapter of installed.project.chapters) for (const block of chapter.blocks) {
            const scope = context.scopes.get(block.id);
            if (!scope || block.hidden || !block.text.trim()) continue;
            const binding = byBlock.get(block.id);
            const selected = binding?.reading?.selected;
            const text = selected && installed.project.reading_revisions?.[`${selected.id}@${selected.rev}`];
            const sample = binding?.sample;
            scope.capture = owner.capture(block.id, scope.role, installed.revision, block.text, binding?.reading,
              current, text, refresh, sample?.purpose === "line" ? bySample.get(sample.id) : undefined);
            if (!scope.role || scope.source === "off" || !send || !context.style) continue;
            const pending = previous?.block.id === block.id && previous.role === scope.role
              && previous.block.text === block.text && previous.block.active === block.active ? previous : undefined;
            if (binding?.reading?.approved && binding.languagePlan && text?.trim()) {
              const request = pending ? owner.audition(installed.revision, current, pending.revision) : send;
              if (request) scope.audition = createAudition(pid, pending?.revision ?? installed.revision, pending?.block ?? block,
                text, binding.languagePlan.speechLang.effective, scope.role, request, current, refresh, owner.remember, pending);
            }
          }
        }
        const request = owner.ipa(response, installed.revision);
        if (!request) {
          context.ipa = null;
          context.ipaReason = "acting_window_only";
        } else {
          context.ipa = async (book, bid, rev, action) => {
            if (!valid() || !installed.current() || !context.scopes.has(bid)) throw Error("stale_source");
            try {
              const reply = await request(book, bid, rev, action);
              if (action && "change" in action) refresh(rev + 1);
              else if (!valid() || !installed.current()) throw Error("stale_source");
              return reply;
            } catch (error) {
              if (error === "project_changed") refresh();
              throw error;
            }
          };
        }
        const unlink: UnlinkTransport = (book, bid, body) => {
          const state = managedTakeState(installed.project, bid, body.take);
          if (!valid() || !installed.sending() || book !== pid || body.expected_revision !== installed.revision || body.confirmed !== true
            || !context.scopes.get(bid)?.linkedTakes.includes(body.take) || !state?.managed
            || state.plan_id !== body.plan_id || state.recipe_hash !== body.recipe_hash) {
            throw new Error("acting_forbidden");
          }
          // unlinkManaged has already entered the exclusive replacement section.
          live = false;
          return owner.unlink(book, bid, body);
        };
        const reading = owner.reading(installed.project, installed.revision, new Map(),
          JSON.stringify([pid, installed.revision]), current, refresh);
        setSession({ owner, installed, context, unlink, current, reading });
      } catch (problem) {
        if (live) {
          invalidate();
          if (problem !== "acting_unavailable") console.error("acting_discovery_failed");
        }
      }
    };
    void discover();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [owner, installed, pid]);
  const active = session && owner === session.owner && installed === session.installed && owner.current() ? session : undefined;
  useProposals(active);
  return active;
}
