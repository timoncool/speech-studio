// Открыть настройки на нужном разделе из любого места окна: цель — «раздел» или «раздел:часть»
// (часть — блок раздела, к которому прокрутить, например "cloud:key").
import { createContext } from "react";

export const ModelFocusContext = createContext<string | undefined>(undefined);

export const OPEN_SETTINGS_EVENT = "speech:open-settings";
export const OPEN_HELP_EVENT = "speech:open-help";

export const SETTINGS_SECTIONS = ["models", "cloud", "quality", "network", "interface", "sound", "shortcuts", "voicegate", "agent", "api", "privacy", "about"] as const;
export type SettingsSection = (typeof SETTINGS_SECTIONS)[number];

export type SettingsTarget = { section: SettingsSection; part: string | null };

export function openSettings(target: string): void {
  window.dispatchEvent(new CustomEvent<string>(OPEN_SETTINGS_EVENT, { detail: target }));
}

// Цель, которую окно настроек умеет открыть: раздел из `available`, иначе null (не молча первый раздел).
export function parseSettingsTarget(target: string | null | undefined, available: readonly SettingsSection[]): SettingsTarget | null {
  const [page, part] = (target ?? "").split(":");
  if (page === "interface" && (part === "volume" || part === "acting") && available.includes("sound")) return { section: "sound", part };
  const section = available.find((s) => s === page);
  return section ? { section, part: part || null } : null;
}

export function openHelp(): void {
  window.dispatchEvent(new Event(OPEN_HELP_EVENT));
}
