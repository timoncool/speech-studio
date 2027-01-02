import type { KeyboardEvent } from "react";

export function switchTab<T extends string>(event: Pick<KeyboardEvent<HTMLButtonElement>, "key" | "currentTarget" | "preventDefault">, select: (key: T) => void) {
  const current = event.currentTarget;
  const tabs = Array.from(current.parentElement!.querySelectorAll<HTMLButtonElement>('button[data-source]')).filter(tab => !tab.disabled);
  const index = tabs.indexOf(current);
  if (index < 0) return;
  const next = event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1
    : event.key === "ArrowRight" ? (index + 1) % tabs.length
    : event.key === "ArrowLeft" ? (index + tabs.length - 1) % tabs.length : null;
  if (next === null) return;
  event.preventDefault();
  select(tabs[next].dataset.source as T);
  tabs[next].focus();
}
