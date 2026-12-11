/**
 * A row that leaves on a pointer press must not vanish before that press's click lands: its release waits for the
 * pointer's own completion, a row that regains the focus or asks to be kept cancels it, and a release owed by a row that
 * already lost the focus is not abandoned when another pointer contact begins — it completes with that press.
 */

type Pending = () => void;

const pending = new Map<string, Pending>();
const panels = new Map<string, HTMLElement>();
let pressed = false;
let flushTimer: number | null = null;
let watchers = 0;

function armFlush() {
  if (flushTimer !== null) return;
  // The click of a press is dispatched after its pointerup, and a release asked for with no press waits for the commit
  // its own click causes: the rows leave once the task that scheduled them has landed.
  flushTimer = window.setTimeout(() => {
    flushTimer = null;
    const releases = [...pending.values()];
    pending.clear();
    for (const release of releases) release();
  }, 0);
}

function onDown() {
  // A new press does not discard a release owed to a row that lost the focus meanwhile: that row cannot regain it by this
  // press's completion, and the row's own focus/keep path is what cancels a release the reader returned to. An armed
  // flush is only disarmed: its releases stay owed and complete with this press's pointerup, never before its click.
  pressed = true;
  if (flushTimer !== null) { window.clearTimeout(flushTimer); flushTimer = null; }
}

function onUp() {
  pressed = false;
  if (!pending.size) return;
  if (flushTimer !== null) window.clearTimeout(flushTimer);
  flushTimer = null;
  armFlush();
}

/** Starts following the pointer before the first release is asked for, so a press already in flight is known. */
export function watchRowRelease() {
  if (++watchers === 1) {
    window.addEventListener("pointerdown", onDown, true);
    window.addEventListener("pointerup", onUp, true);
    window.addEventListener("pointercancel", onUp, true);
    window.addEventListener("blur", onUp);
  }
  return () => {
    if (--watchers !== 0) return;
    window.removeEventListener("pointerdown", onDown, true);
    window.removeEventListener("pointerup", onUp, true);
    window.removeEventListener("pointercancel", onUp, true);
    window.removeEventListener("blur", onUp);
    if (flushTimer !== null) window.clearTimeout(flushTimer);
    flushTimer = null;
    pressed = false;
    pending.clear();
    panels.clear();
  };
}

/** Releases `id` when the pointer that moved the focus away completes; with no press in flight it waits for the task the
 * request was made in, so the code that asked for it (and its focus check) sees the committed DOM and a press that starts
 * before the flush suspends it. */
export function scheduleRowRelease(id: string, release: () => void) {
  pending.set(id, release);
  if (!pressed) armFlush();
}

export function cancelRowRelease(id: string) {
  pending.delete(id);
}

/** The panel a row has portaled out of itself: its controls are still the row's focus boundary. */
export function registerRowPanel(id: string, panel: HTMLElement | null) {
  if (panel) panels.set(id, panel); else panels.delete(id);
}

/** Whether the row's own subtree holds the keyboard's focus. */
export function rowContainsFocus(id: string): boolean {
  const active = document.activeElement;
  if (!active || active === document.body) return false;
  return !!document.getElementById(`block-${id}`)?.contains(active);
}

/** Whether the row or its portaled panel holds the keyboard's focus. */
export function rowHoldsFocus(id: string): boolean {
  if (rowContainsFocus(id)) return true;
  const active = document.activeElement;
  if (!active || active === document.body) return false;
  const panel = panels.get(id);
  return !!panel?.contains(active);
}

/** The retained ids whose blocks the project still has: an id that lost its block must not come back with an Undo. */
export function retainedAlive(kept: readonly string[], alive: { has(id: string): boolean }): readonly string[] {
  return kept.every((id) => alive.has(id)) ? kept : kept.filter((id) => alive.has(id));
}
