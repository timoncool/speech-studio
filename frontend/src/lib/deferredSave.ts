/**
 * A save put off until the changes stop: `schedule` starts the wait over, `flush` saves what waits now and waits for
 * the save already running — a panel that closes must not drop the last edit together with its timer, nor take a save
 * it has not seen finish for a saved one.
 */
export function deferredSave(delay: number) {
  let timer: number | null = null;
  let waiting: (() => Promise<void>) | null = null;
  /** The save this saver started and has not seen finish, if any: a saver runs its saves one at a time. */
  let running: { promise: Promise<void>; task: () => Promise<void> } | null = null;
  /** The wait generation: `cancel` drops the failure of the save it canceled, so its stale snapshot is not retried. */
  let generation = 0;

  const run = async (): Promise<void> => {
    while (running) {
      const previous = running;
      try {
        await previous.promise;
      } catch (e) {
        // A newer wait (an edit made while the failed save ran) is not lost with that failure: the failed save reports
        // it to its own caller, and this run goes on to save what waits now. With nothing waiting, the failure is this
        // run's answer too, so a closing flush still keeps the panel open.
        if (!waiting || waiting === previous.task) throw e;
      }
    }
    if (timer !== null) {
      window.clearTimeout(timer);
      timer = null;
    }
    const task = waiting;
    waiting = null;
    if (!task) return;
    const attemptGeneration = generation;
    const attempt = { promise: task(), task };
    running = attempt;
    try {
      await attempt.promise;
    } catch (e) {
      // Несохранённая правка остаётся ждать: иначе следующее закрытие увидит пустой flush и закроет окно, бросив её.
      // Отменённая `cancel` правка — нет: её состояние уже не то, что надо сохранить.
      if (attemptGeneration === generation && !waiting) waiting = task;
      throw e;
    } finally {
      if (running === attempt) running = null;
    }
  };

  const flush = async (): Promise<void> => {
    if (timer !== null) {
      window.clearTimeout(timer);
      timer = null;
    }
    while (running || waiting) await run();
  };

  return {
    /** Ask for `task` once nothing else is scheduled within the delay; the last task asked for wins. */
    schedule(task: () => Promise<void>) {
      waiting = task;
      if (timer !== null) window.clearTimeout(timer);
      // the wait may end while an earlier save is still running: `run` makes it wait for that one
      timer = window.setTimeout(() => { void run().catch(() => undefined); }, delay);
    },
    /** Save what waits now and wait for the save in flight; a failed save rejects. */
    flush,
    /**
     * Forget a wait that has not started and drop a running save's failure: the state both would save is no longer the
     * one to save (a foreign change made it stale), so neither may come back with a retry.
     */
    cancel() {
      generation += 1;
      if (timer !== null) {
        window.clearTimeout(timer);
        timer = null;
      }
      waiting = null;
    },
  };
}
