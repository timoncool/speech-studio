import { ApiError, JobCancelledError } from "./api";
import { coveringLayerOpen } from "./escape";
import { binding, modalOpen, SHORTCUT_IDS, typingIn } from "./shortcuts";

export function transportSpace(e: KeyboardEvent): boolean {
  if (e.key !== " " || e.defaultPrevented || e.isComposing || e.keyCode === 229 || e.repeat ||
      e.ctrlKey || e.altKey || e.metaKey || e.shiftKey || typingIn(e.target) ||
      modalOpen() || coveringLayerOpen() || document.querySelector('[role="menu"],[role="listbox"]') ||
      SHORTCUT_IDS.some(id => binding(id) === "Space")) return false;
  return !e.composedPath().some(node => node instanceof Element && node.matches(
    'input,textarea,select,button,a,summary,audio,video,[contenteditable],[role="button"],[role="slider"],[role="switch"],[role="checkbox"],[role="radio"],[role="textbox"],[role="combobox"],[role^="menu"],[role="spinbutton"]'
  ));
}

type Owner = { id: string; ids: readonly string[] | null; completion?: Promise<void> };

export class RestartTake {
  readonly pid: string;
  constructor(pid: string) { this.pid = pid; }

  private intent: symbol | null = null;

  get pending() { return this.intent !== null; }
  clear() { this.intent = null; }

  async request(bid: string, owner: Owner | null, actions: {
    stop: () => void;
    cancel: (id: string) => Promise<unknown>;
    current: () => boolean;
    edits: Set<Promise<void>>;
    run: (current: () => boolean) => Promise<void>;
    busy: () => void;
    failed: (error: unknown) => void;
  }) {
    if (this.pending) return;
    if (owner && (!owner.completion || owner.ids?.length !== 1 || owner.ids[0] !== bid)) {
      actions.busy();
      return;
    }
    actions.stop();
    const token = Symbol();
    this.intent = token;
    const current = () => this.intent === token && actions.current();
    try {
      if (owner?.completion) {
        // Neither the cancel acknowledgement nor job_finished supplies a terminal outcome.
        await Promise.all([
          actions.cancel(owner.id).catch(error => {
            if (!(error instanceof ApiError && error.code === "job_finished")) throw error;
          }),
          owner.completion.catch(error => {
            if (!(error instanceof JobCancelledError)) throw error;
          }),
        ]);
      }
      while (current() && actions.edits.size) await Promise.all(actions.edits);
      if (current()) await actions.run(current);
    } catch (error) {
      if (current()) actions.failed(error);
    } finally {
      if (this.intent === token) this.clear();
    }
  }
}
