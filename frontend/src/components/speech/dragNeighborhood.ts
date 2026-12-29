export function dragNeighborhood(
  shown: readonly string[], active: string, over: string | null,
  index = new Map(shown.map((id, i) => [id, i])),
): Set<string> {
  const neighbors = new Set<string>();
  for (const anchor of [active, over]) {
    if (anchor === null) continue;
    const at = index.get(anchor);
    if (at === undefined) continue;
    const end = Math.min(shown.length, at + 3);
    for (let i = Math.max(0, at - 2); i < end; i++) neighbors.add(shown[i]);
  }
  return neighbors;
}

export type DragNeighborhood = {
  has(id: string): boolean;
  subscribe(id: string, changed: () => void): () => void;
  set(next: Set<string>): void;
};

export function createDragNeighborhood(): DragNeighborhood {
  let members = new Set<string>();
  const listeners = new Map<string, Map<() => void, number>>();

  function notify(id: string) {
    const callbacks = listeners.get(id);
    if (callbacks) for (const changed of [...callbacks.keys()]) changed();
  }

  return {
    has: (id) => members.has(id),
    subscribe(id, changed) {
      const callbacks = listeners.get(id) ?? new Map<() => void, number>();
      listeners.set(id, callbacks);
      callbacks.set(changed, (callbacks.get(changed) ?? 0) + 1);
      let subscribed = true;
      return () => {
        if (!subscribed) return;
        subscribed = false;
        const count = callbacks.get(changed)!;
        if (count > 1) callbacks.set(changed, count - 1);
        else callbacks.delete(changed);
        if (!callbacks.size) listeners.delete(id);
      };
    },
    set(next) {
      const previous = members;
      members = new Set(next);
      for (const id of previous) if (!members.has(id)) notify(id);
      for (const id of members) if (!previous.has(id)) notify(id);
    },
  };
}
