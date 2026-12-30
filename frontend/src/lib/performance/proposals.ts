import { useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { openEditor } from "../editorBridge";
import { bridgeWindow, PERFORMANCE_REVIEW, subscribeWindow, useBridgeCommand, type BridgeArgs } from "../mcpBridge";
import type { Session } from "./session";
import { pairChannel } from "./transport";

type ReviewTarget = { mode: "style" | "role" | "prosody" | "reading"; bid: string }
  | { mode: "batch"; chapter: string; selected_ids: string[] };
export type PerformanceReview = {
  id: string; session: Session; target: ReviewTarget; opened: boolean;
  decide: (open: boolean) => Promise<void>;
};
const reviews = new Map<string, PerformanceReview>();

const listeners = new Set<() => void>();
const subscribeReview = (listener: () => void) => {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
};
const first = () => reviews.values().next().value;
export const usePerformanceReview = () => useSyncExternalStore(subscribeReview, first);
export function dismissReview(id: string) {
  reviews.delete(id);
  for (const listener of listeners) listener();
}

function checkedTarget(raw: unknown, session: Session): ReviewTarget {
  const invalid = Error("invalid_target");
  if (!raw || typeof raw !== "object" || !("mode" in raw)) throw invalid;
  const { context, installed, reading } = session;
  const { chapters } = installed.project;
  const { mode } = raw;
  if (mode === "batch") {
    if (Object.keys(raw).length !== 3 || !("chapter" in raw) || !("selected_ids" in raw)) throw invalid;
    const chapter = chapters.find(item => item.id === raw.chapter);
    const ids = raw.selected_ids;
    if (!chapter || !Array.isArray(ids) || !ids.length || ids.length > 32 || new Set(ids).size !== ids.length
      || !ids.every(id => typeof id === "string" && context.scopes.get(id)?.batch?.current()
        && chapter.blocks.some(block => block.id === id && !block.hidden && block.text.trim()))) throw invalid;
    return { mode, chapter: chapter.id, selected_ids: [...ids] };
  }
  if (Object.keys(raw).length !== 2 || !("bid" in raw) || typeof raw.bid !== "string") throw invalid;
  const bid = raw.bid;
  const scope = context.scopes.get(bid);
  const block = chapters.flatMap(item => item.blocks).find(item => item.id === bid);
  if (!scope || !block || block.hidden || !block.text.trim()) throw invalid;
  if (mode === "reading" && reading?.current() && reading.targets.has(bid)) return { mode, bid };
  if (!scope.role || scope.source === "off" || !context.style?.current()) throw invalid;
  if (mode === "style" || mode === "role") return { mode, bid };
  if (mode === "prosody" && block.takes.some(take => take.n === block.active) && scope.audition
    && pairChannel(context.pid, context.revision, scope.audition)) return { mode, bid };
  throw invalid;
}

export function useProposals(session?: Session) {
  const receive = useRef<((args: BridgeArgs) => Promise<void>) | undefined>(undefined);
  useBridgeCommand(PERFORMANCE_REVIEW, args => receive.current?.(args));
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
    let live = true;
    const seen = new Set<string>();
    const withdrawn = new Set<string>();
    const bound = send({ bind: { style_blocks, reading_blocks, prosody_blocks, batch } }).then(reply => {
      if (!("bound" in reply) || reply.bound !== true) throw Error("acting_response");
      return true;
    }).catch(() => {
      if (live && current()) console.error("proposal_bind_failed");
      return false;
    });

    receive.current = async args => {
      const id = args.proposal_id;
      if (Object.keys(args).length !== 2 || typeof args.withdrawn !== "boolean" || typeof id !== "string"
        || !/^[a-f0-9]{8}-(?:[a-f0-9]{4}-)4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(id)) return;
      if (args.withdrawn) {
        withdrawn.add(id);
        dismissReview(id);
        return;
      }
      if (seen.has(id) || withdrawn.has(id)) return;
      seen.add(id);
      const editor = openEditor();
      if (editor?.kind !== "speech" || editor.pid !== context.pid) return;
      const selection = JSON.stringify(editor.state().selected);
      const valid = () => live && current() && stream === bridgeWindow() && !withdrawn.has(id)
        && editor === openEditor() && JSON.stringify(editor.state().selected) === selection;
      const proposal_id = id;
      try {
        if (!await bound || !valid()) return;
        const reply = await send({ deliver: { proposal_id } });
        if (!valid()) return;
        if (!("status" in reply) || reply.status !== "delivered" || !("target" in reply)) throw Error("acting_response");
        const target = checkedTarget(reply.target, session);
        let deciding = false;
        const decide = async (open: boolean) => {
          if (deciding || reviews.get(id)?.decide !== decide) return;
          deciding = true;
          try {
            if (!valid()) return dismissReview(id);
            checkedTarget(target, session);
            const result = await send(open ? { open: { proposal_id } } : { reject: { proposal_id } });
            if (reviews.get(id)?.decide !== decide) return;
            if (!valid()) return dismissReview(id);
            if (!("status" in result) || result.status !== (open ? "opened" : "rejected") || !("target" in result)
              || JSON.stringify(checkedTarget(result.target, session)) !== JSON.stringify(target)) throw Error("acting_response");
            if (!open) return dismissReview(id);
            reviews.set(id, { id, session, target, opened: true, decide });
            for (const listener of listeners) listener();
          } catch {
            if (reviews.get(id)?.decide === decide) dismissReview(id);
            console.error("proposal_decision_failed");
          }
        };
        reviews.set(id, { id, session, target, opened: false, decide });
        for (const listener of listeners) listener();
      } catch {
        if (live && !withdrawn.has(id)) console.error("proposal_delivery_failed");
      }
    };
    return () => {
      live = false;
      receive.current = undefined;
      for (const [id, row] of reviews) if (row.session === session) dismissReview(id);
    };
  }, [stream, session]);
}
