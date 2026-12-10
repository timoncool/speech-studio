/**
 * A save put off until the changes stop: `schedule` starts the wait over, `flush` saves what waits now — a panel that
 * closes must not drop the last edit together with its timer.
 */
export function deferredSave(delay: number) {
  let timer: number | null = null;
  let waiting: (() => Promise<void>) | null = null;

  const flush = async (): Promise<void> => {
    if (timer !== null) {
      window.clearTimeout(timer);
      timer = null;
    }
    const task = waiting;
    waiting = null;
    if (task) await task();
  };

  return {
    /** Ask for `task` once nothing else is scheduled within the delay; the last task asked for wins. */
    schedule(task: () => Promise<void>) {
      waiting = task;
      if (timer !== null) window.clearTimeout(timer);
      timer = window.setTimeout(() => { void flush(); }, delay);
    },
    /** Save what waits now, if anything. */
    flush,
  };
}
