// Studio Hub в окне: анонимная статистика (выбор и что уходит) и новости хаба поверх вшитых.
import { useEffect, useSyncExternalStore } from "react";
import i18next from "i18next";
import { BASE } from "./api";
import { JOBS_CHANGED, SETTINGS_CHANGED } from "./mcpBridge";
import { openSettings } from "./settingsNav";

/** Where an `open` button leads: the studio's news, settings, models or update screen. */
export type HubTarget = "news" | "settings" | "models" | "update";
export interface HubButton { label: string; action: "url" | "dismiss" | "open"; url?: string; target?: HubTarget; style: "primary" | "secondary" }
export interface HubContent { title: string; body: string; buttons: HubButton[] }
/** The sections a notice may show in; every studio maps its own screens to them. */
export type HubView = "create" | "library" | "news" | "tools" | "settings";
export interface HubItem {
  id: string;
  kind: "news" | "bar" | "popup";
  priority: number;
  date: string | null;
  content: Record<string, HubContent>;
  eligible: boolean;
  dismissible: boolean;
  theme: HubTheme | null;
  image: string | null;
  ad: { label: boolean; erid?: string } | null;
  rules: { delay_s: number; views: HubView[] | null };
}
export type HubTheme = "sunset" | "orchid" | "lime" | "graphite";
export interface HubState {
  busy: boolean;
  local_only: boolean;
  telemetry: { enabled: boolean; acknowledged: boolean; disabledByEnv: boolean; install: string | null };
  news: { enabled: boolean };
  privacyError: string | null;
  source: string | null;
  fetchedAt: number | null;
  lastError: string | null;
  items: HubItem[];
}

const CHANGED = "speech:hub-changed";

async function call<T>(path: string, init?: RequestInit): Promise<T> {
  const r = await fetch(`${BASE}${path}`, init);
  if (!r.ok) throw new Error(`${path}: HTTP ${r.status}`);
  return (await r.json()) as T;
}

export const hubChanged = (): void => { window.dispatchEvent(new Event(CHANGED)); };

export const telemetryPreview = () => call<{ enabled: boolean; report: unknown }>("/v1/hub/telemetry/preview");
export const resetInstall = () => call<unknown>("/v1/hub/telemetry/reset", { method: "POST" });
export const refreshHub = async () => {
  if (!state?.news.enabled || state.saving || state.failedChoice) {
    throw Object.assign(new Error(i18next.t("common.error")), { code: "hub_news_disabled" });
  }
  return call<unknown>("/v1/hub/refresh", { method: "POST" });
};
const shown = new Set<string>();

export async function reportNotice(id: string, event: "shown" | "clicked" | "dismissed", button?: `b${number}` | `u${string}`) {
  if (!state?.news.enabled || state.saving || state.failedChoice) return;
  if (event === "shown") {
    if (shown.has(id)) return;
    shown.add(id);
  } else {
    ++generation;
  }
  try {
    if (event === "clicked" && !state.telemetry.enabled) return;
    await call<{ ok: true }>(`/v1/hub/notices/${encodeURIComponent(id)}/${event}${button ? `?button=${encodeURIComponent(button)}` : ""}`, { method: "POST" });
  } catch (error) {
    if (event === "shown") shown.delete(id);
    throw error;
  } finally {
    if (event !== "shown") hubChanged();
  }
}

export function reportHubLink(id: string, target: EventTarget) {
  const address = target instanceof Element && target.closest("a")?.getAttribute("href");
  if (!address) return;
  // Hub FNV-1a uses the author's UTF-8 bytes, before browser URL normalization.
  let hash = 0x811c9dc5;
  for (const byte of new TextEncoder().encode(address)) {
    hash = Math.imul(hash ^ byte, 0x01000193);
  }
  reportNotice(id, "clicked", `u${(hash >>> 0).toString(16).padStart(8, "0")}`)
    .catch((error: unknown) => console.warn("[hub] link not recorded:", error));
}

/** Состояние хаба для языка окна: один опрос на окно раз в минуту и после любого изменения выбора. */
type Privacy = Pick<HubState, "telemetry" | "news" | "local_only">;
type Choice = { telemetry: boolean; news: boolean; local_only: boolean; initial?: boolean };
type Snapshot = HubState & { saving?: boolean; failedChoice?: Choice };
const listeners = new Set<() => void>();
let state: Snapshot | null = null;
let language: string | undefined;
let generation = 0;

function publish(next: Snapshot | null) {
  state = next;
  listeners.forEach((listener) => listener());
}

function confirmed({ telemetry, news, local_only }: Privacy): Privacy {
  if (typeof news?.enabled !== "boolean" || typeof telemetry?.enabled !== "boolean" ||
      typeof local_only !== "boolean" ||
      typeof telemetry.acknowledged !== "boolean" || typeof telemetry.disabledByEnv !== "boolean" ||
      !(telemetry.install === null || typeof telemetry.install === "string")) {
    throw new Error("hub_invalid_privacy_state");
  }
  return { news, local_only, telemetry: { ...telemetry, enabled: telemetry.enabled && telemetry.acknowledged && !telemetry.disabledByEnv } };
}

const emptyFeed = { source: null, fetchedAt: null, lastError: null, items: [] };

async function load() {
  if (!language || state?.saving || state?.failedChoice) return;
  const request = ++generation;
  try {
    const data = await call<HubState>(`/v1/hub/state?lang=${encodeURIComponent(language)}`);
    if (request !== generation) return;
    if (data.privacyError !== null || !Array.isArray(data.items)) throw new Error(data.privacyError || "hub_invalid_state");
    const privacy = confirmed(data);
    publish({ ...data, ...privacy, ...(privacy.news.enabled ? {} : emptyFeed) });
  } catch (error) {
    if (request !== generation) return;
    console.warn("[hub]", error);
    publish({
      ...emptyFeed, busy: true, privacyError: String(error), local_only: true,
      telemetry: { enabled: false, acknowledged: false, disabledByEnv: false, install: null },
      news: { enabled: false },
    });
  }
}

export function initializeHubDefaults(snapshot: Snapshot) {
  if (snapshot !== state || snapshot.telemetry.acknowledged || snapshot.failedChoice) return;
  return savePrivacy({ initial: true, telemetry: !snapshot.telemetry.disabledByEnv, news: true, local_only: false });
}

export async function savePrivacy(choice: Choice) {
  if (!state || state.saving || state.privacyError !== null) return;
  if (choice.initial && state.telemetry.acknowledged) return;
  const telemetry = choice.telemetry && !state.telemetry.disabledByEnv;
  const news = choice.news;
  const local_only = choice.local_only;
  // Revoke locally before the POST; neither an outstanding poll nor a failed write can restore the feed.
  ++generation;
  const pending = {
    ...state, saving: true, failedChoice: undefined, local_only: state.local_only || local_only,
    telemetry: { ...state.telemetry, enabled: state.telemetry.enabled && telemetry },
    news: { enabled: state.news.enabled && news },
    ...emptyFeed,
  };
  publish(pending);
  try {
    const applied = confirmed(await call<Privacy>("/v1/hub/privacy", {
      method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ ...choice, telemetry }),
    }));
    if ((!news && applied.news.enabled) || (!telemetry && applied.telemetry.enabled) || (local_only && !applied.local_only)) throw new Error("hub_revocation_refused");
    publish({ ...state, ...applied, saving: false, ...(!applied.news.enabled ? emptyFeed : {}) });
    hubChanged();
  } catch (error) {
    console.warn("[hub]", error);
    publish({ ...state, local_only: true, saving: false, failedChoice: { ...choice, telemetry } });
  }
}

if (typeof window !== "undefined") {
  window.addEventListener(CHANGED, load);
  window.addEventListener(JOBS_CHANGED, (event) => {
    const busy = (event as CustomEvent<{ busy?: boolean }>).detail?.busy;
    if (typeof busy !== "boolean") return;
    ++generation;
    if (state) publish({ ...state, busy: true });
    if (!busy || !state) hubChanged();
  });
  window.addEventListener(SETTINGS_CHANGED, (event) => {
    if ((event as CustomEvent<{ changed: string }>).detail?.changed !== "everything") return;
    if (state) publish({ ...state, busy: true, ...emptyFeed });
    hubChanged();
  });
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function useHubState(lang: string): Snapshot | null {
  const snapshot = useSyncExternalStore(subscribe, () => state);
  useEffect(() => {
    if (language === lang) return;
    if (!language) window.setInterval(load, 60_000);
    language = lang;
    if (state) publish({ ...state, ...emptyFeed });
    void load();
  }, [lang]);
  return language === lang ? snapshot : null;
}

/** A strip or a popup shows now: the hub allows it in this launch, its delay from the window being ready has passed and
 * the window is in one of its sections (none named: anywhere). */
export function showsNow(item: HubItem, elapsed: number, view: HubView): boolean {
  return item.eligible && elapsed >= (item.rules?.delay_s ?? 0) && (!item.rules?.views || item.rules.views.includes(view));
}

/** A notice's picture: a hub media key, served by the studio, or a full address. */
export function hubMediaUrl(image: string): string {
  if (!state?.news.enabled || state.saving || state.failedChoice) return "about:blank";
  return /^https?:\/\//.test(image) ? image : `${BASE}/v1/hub/media/${encodeURIComponent(image)}`;
}

const OPEN_NEWS = "speech:open-news";
/** Opens the news list from anywhere in the window (a hub button's `open: news`). */
export const openNews = (): void => { window.dispatchEvent(new Event(OPEN_NEWS)); };
export const onOpenNews = (open: () => void): (() => void) => {
  window.addEventListener(OPEN_NEWS, open);
  return () => window.removeEventListener(OPEN_NEWS, open);
};

/** An `open` button's screen: the news list, the settings (their first section, as the gear opens them), the models,
 * or «About», where the version and its releases are. */
export function openHubTarget(target: HubTarget): void {
  if (target === "news") openNews();
  else openSettings(target === "update" ? "about" : "models");
}

export function hubText(item: HubItem, lang: string): HubContent | undefined {
  return item.content[lang] ?? item.content.en ?? Object.values(item.content)[0];
}

/** The strip gradients and text colours, the hub's own (studio-hub src/shared/themes.ts), copied by value. */
export const HUB_GRADIENTS: Record<HubTheme, string> = {
  sunset: "linear-gradient(90deg, #f97316 0%, #db2777 100%)",
  orchid: "linear-gradient(90deg, #ec4899 0%, #9333ea 100%)",
  lime: "linear-gradient(90deg, #c6f24e 0%, #5be0c8 100%)",
  graphite: "linear-gradient(90deg, #27272a 0%, #3f3f46 100%)",
};
export const HUB_TEXT: Record<HubTheme, string> = { sunset: "#ffffff", orchid: "#ffffff", lime: "#0b0c0e", graphite: "#ffffff" };
const THEMES: HubTheme[] = ["sunset", "orchid", "lime", "graphite"];
/** A strip's colour: its own theme, or the next one by its place in the stack. */
export const stackTheme = (theme: HubTheme | null, index: number): HubTheme => theme ?? THEMES[index % THEMES.length];
