import { errorText } from "./voices";

type Transition = "back" | "quality" | "lint" | "replace" | "fragment" | "compare" | "tracks" | "book";

export function savedProjectAction(flushStrict: () => Promise<void>, onError: (message: string | null) => void) {
  const pending = new Set<Transition>();
  return async (key: Transition, action: () => void | Promise<void>): Promise<void> => {
    if (pending.has(key)) return;
    pending.add(key);
    onError(null);
    try {
      await flushStrict();
      await action();
    } catch (problem) {
      onError(errorText(problem));
    } finally {
      pending.delete(key);
    }
  };
}
