import { createContext, useLayoutEffect, useMemo, useRef } from "react";

/** Only the live row needs to tell its virtual slot about focus (including portals) and presses. */
export const RowHold = createContext<((held: boolean) => void) | null>(null);

type Press = {
  pointerId: number;
  target: EventTarget | null;
  released: boolean;
  timer?: number;
  pending: Set<() => void>;
};

let press: Press | null = null;
let subscribers = 0;

function finish(current: Press) {
  if (press === current) press = null;
  window.clearTimeout(current.timer);
  for (const release of current.pending) release();
}

function finishLater(current: Press, delay = 0) {
  window.clearTimeout(current.timer);
  current.timer = window.setTimeout(() => finish(current), delay);
}

function down(event: PointerEvent) {
  if (press && !press.released && event.pointerType === "touch" && !event.isPrimary) return;
  // A new press may be bringing focus back to a row awaiting release.
  if (press) {
    if (press.pending.size) finishLater(press);
    else finish(press);
  }
  press = { pointerId: event.pointerId, target: event.target, released: false, pending: new Set() };
}

function up(event: PointerEvent) {
  if (!press || press.pointerId !== event.pointerId || press.released) return;
  press.released = true;
  // A drag or a disabled control may never produce a click. Only bound the wait *after* lift.
  const button = press.target instanceof Element && press.target.closest("button");
  const sameTarget = event.target === press.target || (button && event.target instanceof Node && button.contains(event.target));
  finishLater(press, sameTarget && event.target instanceof Element && event.button === 0 ? 1000 : 0);
}

function click(event: MouseEvent) {
  if (!press?.released || ("pointerId" in event && event.pointerId !== press.pointerId)) return;
  // Capture sees even a stopped click. A task (not a microtask) also lets its React handlers finish.
  finishLater(press);
}

function abort(event: PointerEvent) {
  if (press && press.pointerId === event.pointerId) finish(press);
}

function blur() {
  if (press) finish(press);
}

function subscribe() {
  if (++subscribers === 1) {
    window.addEventListener("pointerdown", down, true);
    window.addEventListener("pointerup", up, true);
    window.addEventListener("pointercancel", abort, true);
    window.addEventListener("click", click, true);
    window.addEventListener("blur", blur);
  }
  return () => {
    if (--subscribers !== 0) return;
    window.removeEventListener("pointerdown", down, true);
    window.removeEventListener("pointerup", up, true);
    window.removeEventListener("pointercancel", abort, true);
    window.removeEventListener("click", click, true);
    window.removeEventListener("blur", blur);
    if (press) finish(press);
  };
}

/** A focused row and the editor's previous panel can both leave during the same press. */
export function useRowRetention(release: (id: string) => void) {
  const latest = useRef(release);
  useLayoutEffect(() => { latest.current = release; });
  const pending = useRef(new Map<string, { owner: Press; complete: () => void }>());
  useLayoutEffect(() => {
    const entries = pending.current;
    const unsubscribe = subscribe();
    return () => {
      for (const { complete } of entries.values()) complete();
      unsubscribe();
    };
  }, []);

  return useMemo(() => {
    function cancel(id: string) {
      const item = pending.current.get(id);
      if (!item) return;
      item.owner.pending.delete(item.complete);
      if (item.owner !== press && !item.owner.pending.size) window.clearTimeout(item.owner.timer);
      pending.current.delete(id);
    }
    function defer(id: string) {
      cancel(id);
      if (!press) { latest.current(id); return; }
      const complete = () => {
        cancel(id);
        latest.current(id);
      };
      pending.current.set(id, { owner: press, complete });
      press.pending.add(complete);
    }
    function forget(ids: Iterable<string>) {
      for (const id of ids) cancel(id);
    }
    return { cancel, defer, forget };
  }, []);
}
