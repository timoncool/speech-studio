import { act, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { onTestFinished } from "vitest";

const mounted: Set<() => Promise<void>> = new Set();

export async function unmountAll() {
  for (const unmount of [...mounted]) await unmount();
}

export async function mount(ui: ReactNode) {
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  let unmounted = false;

  async function rerender(next: ReactNode) {
    await act(async () => root.render(next));
  }

  async function unmount() {
    if (unmounted) return;
    unmounted = true;
    mounted.delete(unmount);
    try {
      await act(async () => root.unmount());
    } finally {
      container.remove();
    }
  }

  mounted.add(unmount);
  onTestFinished(unmount);
  await rerender(ui);
  return { container, rerender, unmount };
}
