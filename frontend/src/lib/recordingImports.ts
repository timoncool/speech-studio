import { useLayoutEffect, useMemo, useSyncExternalStore } from "react";
import { activeTake, sameRecording, type Block, type SpeechProject } from "./speech";

type Receipt = { block: Block } | null;
type Step =
  | { phase: "uploading" | "opening" }
  | { phase: "reading" | "retry"; receipt: Receipt };
type Session = { active: boolean };

function matches(saved: Block, current: Block) {
  const a = activeTake(saved);
  const b = activeTake(current);
  const ref = saved.own_ref;
  return !!ref?.file && ref.file === current.own_ref?.file && ref.text === current.own_ref.text &&
    ref.whole === current.own_ref.whole && saved.active === current.active &&
    saved.text === current.text && saved.pinned === current.pinned &&
    (!a ? !b : sameRecording(a, b) && a.source === b?.source &&
      a.cut?.[0] === b?.cut?.[0] && a.cut?.[1] === b?.cut?.[1]);
}

// A virtualized row does not own its upload. One editor session owns each
// reservation, including the interval between POST, reload and React commit.
function createImports(session: Session) {
  let rows = new Map<string, Step>();
  const listeners = new Set<() => void>();
  function write(id: string, step?: Step) {
    rows = new Map(rows);
    if (step) rows.set(id, step);
    else rows.delete(id);
    for (const update of listeners) update();
  }
  return {
    get: () => rows,
    subscribe(update: () => void) {
      listeners.add(update);
      return () => { listeners.delete(update); };
    },
    reserve(id: string, phase: "opening" | "uploading") {
      if (!session.active || rows.has(id)) return null;
      const token: Step = { phase };
      write(id, token);
      const current = () => session.active && rows.get(id) === token;
      return {
        current,
        cancel: () => { if (current()) write(id); },
        refresh(answer: SpeechProject | undefined, reload: () => void) {
          if (!current()) return;
          const block = answer?.chapters.flatMap(c => c.blocks).find(b => b.id === id);
          write(id, { phase: "reading", receipt: block ? { block } : null });
          reload();
        },
      };
    },
    retry(id: string, reload: () => void) {
      if (session.active && rows.get(id)?.phase === "retry") {
        // Explicit reread accepts the actual server choice, never repeats the upload.
        write(id, { phase: "reading", receipt: null });
        reload();
      }
    },
    commit(current: (id: string) => Block | undefined, fragment: string | null,
      waiting: boolean, failed: boolean, changed: () => void) {
      for (const [id, step] of rows) {
        if (step.phase === "opening" && fragment === id) write(id);
        if (step.phase !== "reading" || waiting) continue;
        const block = current(id);
        if (!failed && !block) {
          write(id);
          changed();
        } else if (failed || (step.receipt && block && !matches(step.receipt.block, block))) {
          write(id, { phase: "retry", receipt: step.receipt });
          changed();
        } else {
          write(id);
        }
      }
    },
  };
}

export function useRecordingImports(session: Session, options: {
  block: (id: string) => Block | undefined;
  fragment: string | null;
  waiting: () => boolean;
  failed: boolean;
  changed: () => void;
}) {
  const imports = useMemo(() => createImports(session), [session]);
  const rows = useSyncExternalStore(imports.subscribe, imports.get);
  useLayoutEffect(() => {
    if (session.active && rows.size) imports.commit(options.block, options.fragment,
      options.waiting(), options.failed, options.changed);
  });
  return { imports, rows };
}
