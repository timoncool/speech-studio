import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { Window } from "happy-dom";
import { afterAll, afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import App from "../src/App";
import WhatsNew from "../src/components/WhatsNew";
import { JOBS_CHANGED, SETTINGS_CHANGED } from "../src/lib/mcpBridge";
import { hubChanged, hubMediaUrl, openNews, refreshHub, reportNotice, savePrivacy, type HubItem, type HubState } from "../src/lib/studioHub";
import { useStore } from "../src/store";

const ui = vi.hoisted(() => ({
  language: "en", t: (key: string) => key, speaking: false, live: new Set<() => void>(),
}));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: ui.t, i18n: { language: ui.language } }) }));
vi.mock("../src/lib/api", () => ({
  jobProgressVersion: () => 0,
  BASE: "", SELECTION_CHANGED: "selection", WINDOW_ID: "test",
  api: { setupReadiness: async () => ({ ready: true }), capabilities: async () => ({ device: "cpu" }) },
}));
vi.mock("../src/lib/livePlayback", () => ({
  useAloudPlayback: () => undefined,
  aloudPlayback: () => ui,
  onLiveEvents: (listener: () => void) => {
    ui.live.add(listener);
    return () => { ui.live.delete(listener); };
  },
}));
vi.mock("../src/lib/talkFeed", () => ({ serveTalkFeed: () => undefined }));
vi.mock("../src/components/ServerOffline", () => ({ default: () => null }));
vi.mock("../src/components/ResourceMonitor", () => ({ default: () => null }));
vi.mock("../src/components/BridgeHost", () => ({ default: () => null }));
vi.mock("../src/components/CloudConsentHost", () => ({ default: () => null }));
vi.mock("../src/components/shell/TopBar", () => ({ default: () => null }));
vi.mock("../src/components/shell/Hotkeys", () => ({ default: () => null }));
vi.mock("../src/components/setup/FirstRun", () => ({ default: () => null }));
vi.mock("../src/components/listening/ListeningPage", () => ({ default: () => null }));
vi.mock("../src/components/speech/SpeechPage", () => ({ default: () => null }));
vi.mock("../src/components/talk/TalkPage", () => ({ default: () => null }));

const first = "https://example.org";
const second = "https://example.org/é%20220";
const request = vi.fn<typeof fetch>();
let server: HubState;
let sequence = 0;
let root: Root;
let container: HTMLElement;

function item(kind: HubItem["kind"]): HubItem {
  const buttons = [
    { action: "url", url: first, label: "one", style: "primary" },
    { action: "url", url: second, label: "two", style: "secondary" },
  ] as const;
  return {
    id: kind + sequence, kind, eligible: true, priority: 1, date: null,
    dismissible: true, theme: null, image: null, ad: { label: true, erid: "123" },
    rules: { delay_s: 0, views: null },
    content: {
      en: { title: kind, body: `[First](${first}) [Second](${second})`, buttons: [...buttons] },
      fr: { title: kind, body: `[Deux](${second}) [Un](${first})`, buttons: [...buttons] },
    },
  };
}

beforeAll(() => { vi.useFakeTimers(); });
afterAll(() => { vi.useRealTimers(); });
beforeEach(() => {
  ui.language = "en-x-" + ++sequence;
  ui.speaking = false;
  useStore.setState(useStore.getInitialState());
  server = {
    busy: false, local_only: false, items: [item("popup")], news: { enabled: true }, privacyError: null,
    telemetry: { enabled: true, acknowledged: true, install: null, disabledByEnv: false },
    source: null, fetchedAt: null, lastError: null,
  };
  request.mockReset().mockImplementation(async (url, init) => {
    if (url === "/v1/hub/state?lang=" + ui.language && !init) return Response.json(server);
    if (String(url).startsWith("/v1/hub/notices/") && init?.method === "POST") return Response.json({ ok: true });
    throw new Error("Unexpected request: " + url);
  });
  vi.stubGlobal("fetch", request);
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.spyOn(window, "open").mockReturnValue(null);
  container = document.createElement("div");
  container.addEventListener("click", event => {
    if ((event.target as Element).closest("a")) event.preventDefault();
  }, true);
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function render() {
  await act(async () => root.render(createElement("div", null, createElement(App), createElement(WhatsNew))));
}
function events() {
  return request.mock.calls.filter(([url]) => String(url).startsWith("/v1/hub/notices/"));
}
function reads() {
  return request.mock.calls.filter(([url]) => String(url).startsWith("/v1/hub/state?"));
}
function deferred() {
  let finish!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  return finish;
}
function jobs(busy: boolean) {
  window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", busy } }));
}
function popup(element = container) {
  return element.querySelector<HTMLElement>('[role="dialog"][aria-labelledby]');
}

it.each(["bar", "popup", "news"] as const)("identifies the original %s links independently of label, language and order", async kind => {
  const notice = item(kind);
  server.items = [notice];
  await render();
  if (kind === "news") await act(async () => openNews());
  const scope = () => container.querySelector<HTMLElement>(kind === "bar" ? '[role="region"]' : kind === "news" ? "article" : '[role="dialog"]')!;
  const prefix = "/v1/hub/notices/" + notice.id;
  expect(scope().textContent).toContain("hub.adErid");
  expect(events()).toEqual([[prefix + "/shown", { method: "POST" }]]);
  await act(async () => scope().click());
  if (kind === "news") {
    const release = container.querySelector<HTMLAnchorElement>('article a[href*="/releases/"]')!;
    await act(async () => release.click());
  }
  expect(events()).toHaveLength(1);
  const links = () => Array.from(scope().querySelectorAll("a"));
  expect(links().map(link => link.getAttribute("href"))).toEqual([first, second]);
  expect(links()[0].href).toBe(first + "/");
  expect(links().every(link => link.rel === "noreferrer" && link.target === "_blank")).toBe(true);
  const child = document.createElement("span");
  links()[0].appendChild(child);
  await act(async () => {
    child.click();
    child.click();
    links()[1].click();
  });
  ui.language = "fr";
  await render();
  expect(links().map(link => link.textContent)).toEqual(["Deux", "Un"]);
  await act(async () => links()[0].click());
  await act(async () => links()[1].click());
  const codes = ["ud56697b0", "ud56697b0", "u01edca8e", "u01edca8e", "ud56697b0"];
  expect(events().slice(1)).toEqual(codes.map(code => [prefix + "/clicked?button=" + code, { method: "POST" }]));
  expect(reads().at(-1)?.[0]).toBe("/v1/hub/state?lang=fr");
});

it("keeps button indices, default actions and local closure on a failed write", async () => {
  server.items = [item("popup"), item("news")];
  await render();
  const failed = deferred();
  const warning = vi.spyOn(console, "warn").mockImplementation(() => undefined);
  const press = (element: Element, label: string) => Array.from(element.querySelectorAll("button")).find(button => button.textContent === label)!.click();
  await act(async () => press(popup()!, "two"));
  expect(window.open).toHaveBeenCalledWith(second, "_blank", "noreferrer");
  expect(popup()).toBeNull();
  expect(reads()).toHaveLength(1);
  await act(async () => failed(new Response(null, { status: 403 })));
  expect(warning).toHaveBeenCalled();
  expect(reads()).toHaveLength(2);
  expect(popup()).toBeNull();
  await act(async () => openNews());
  await act(async () => press(container.querySelector("article")!, "one"));
  expect(window.open).toHaveBeenCalledWith(first, "_blank", "noreferrer");
  expect(events().filter(([url]) => String(url).includes("/clicked"))).toEqual([
    [`/v1/hub/notices/popup${sequence}/clicked?button=b1`, { method: "POST" }],
    [`/v1/hub/notices/news${sequence}/clicked?button=b0`, { method: "POST" }],
  ]);
});

it("invalidates stale reads and waits for the dismissal before loading a fresh feed", async () => {
  await render();
  const stale = deferred();
  hubChanged();
  const dismissed = deferred();
  await act(async () => popup()!.querySelector("button")!.click());
  expect(popup()).toBeNull();
  expect(reads()).toHaveLength(2);
  await act(async () => dismissed(Response.json({ ok: true })));
  expect(reads()).toHaveLength(3);
  await act(async () => stale(Response.json({ ...server, items: [item("bar")] })));
  expect(popup()).toBeNull();
  expect(container.querySelector('[role="region"]')).toBeNull();
  expect(events().map(([url]) => url)).toEqual([`/v1/hub/notices/popup${sequence}/shown`, `/v1/hub/notices/popup${sequence}/dismissed`]);
});

it("blocks an old GET at remote start, rechecks on reconnect and releases only after the last terminal", async () => {
  await render();
  expect(popup()).not.toBeNull();
  const stale = deferred();
  hubChanged();
  server.busy = true;
  await act(async () => jobs(true));
  expect(popup()).toBeNull();
  await act(async () => stale(Response.json({ ...server, busy: false })));
  expect(popup()).toBeNull();
  const recovering = deferred();
  await act(async () => {
    window.dispatchEvent(new CustomEvent(SETTINGS_CHANGED, { detail: { changed: "everything" } }));
  });
  expect(popup()).toBeNull();
  await act(async () => recovering(Response.json(server)));
  expect(popup()).toBeNull();
  await act(async () => { window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { job_id: "A" } })); });
  expect(popup()).toBeNull();
  const fresh = deferred();
  await act(async () => jobs(false));
  expect(popup()).toBeNull();
  server.busy = false;
  await act(async () => fresh(Response.json(server)));
  expect(popup()).not.toBeNull();
  expect(events()).toHaveLength(1);
  expect(reads()).toHaveLength(4);
  await act(async () => { vi.advanceTimersByTime(60_000); });
  expect(reads()).toHaveLength(5);
  expect(events()).toHaveLength(1);
});

it("holds popups during local work and aloud playback even when the server is idle", async () => {
  useStore.getState().setProgress("tts", "", 30);
  await render();
  expect(popup()).toBeNull();
  await act(async () => {
    ui.speaking = true;
    ui.live.forEach(listener => listener());
    useStore.getState().setProgress("error", "");
  });
  expect(popup()).toBeNull();
  await act(async () => {
    ui.speaking = false;
    ui.live.forEach(listener => listener());
  });
  expect(popup()).not.toBeNull();
  await act(async () => useStore.getState().setProgress("tts", ""));
  expect(popup()).toBeNull();
  await act(async () => useStore.getState().setProgress("cancelled", ""));
  expect(popup()).not.toBeNull();
  expect(events()).toHaveLength(1);
});

it("does not revive a failed privacy change on a job transition or reconnect", async () => {
  server.busy = true;
  await render();
  const warning = vi.spyOn(console, "warn").mockImplementation(() => undefined);
  request.mockResolvedValueOnce(new Response(null, { status: 500 }));
  await act(async () => savePrivacy({ news: true, telemetry: false, local_only: false }));
  expect(warning).toHaveBeenCalled();
  server.busy = false;
  await act(async () => {
    jobs(false);
    window.dispatchEvent(new CustomEvent(SETTINGS_CHANGED, { detail: { changed: "everything" } }));
  });
  await reportNotice("remote", "shown");
  expect(hubMediaUrl(first)).toBe("about:blank");
  await expect(refreshHub()).rejects.toThrow();
  expect(popup()).toBeNull();
  expect(request).toHaveBeenCalledTimes(2);
  server.telemetry.enabled = false;
  request.mockResolvedValueOnce(Response.json(server));
  await act(async () => savePrivacy({ news: true, telemetry: false, local_only: false }));
  expect(popup()).not.toBeNull();
});

it("allows local shown and dismissed but not clicks with telemetry off", async () => {
  server.telemetry.enabled = false;
  server.items = [item("bar")];
  await render();
  await act(async () => container.querySelector("a")!.click());
  await act(async () => container.querySelector("button")!.click());
  expect(container.querySelector('[role="region"]')).toBeNull();
  expect(events().map(([url]) => url)).toEqual([`/v1/hub/notices/bar${sequence}/shown`, `/v1/hub/notices/bar${sequence}/dismissed`]);
});

it("makes no notice, media or refresh requests during or after revocation, including on language change", async () => {
  server.busy = true;
  await render();
  const stale = deferred();
  hubChanged();
  const save = deferred();
  let pending!: Promise<void>;
  await act(async () => { pending = savePrivacy({ news: false, telemetry: false, local_only: false }); });
  await act(async () => jobs(false));
  await reportNotice("remote", "clicked", "b0");
  expect(hubMediaUrl(first)).toBe("about:blank");
  await expect(refreshHub()).rejects.toThrow();
  expect(reads()).toHaveLength(2);
  ui.language = "es";
  await render();
  server.news.enabled = false;
  server.telemetry.enabled = false;
  await act(async () => {
    save(Response.json(server));
    await pending;
    stale(Response.json({ ...server, busy: false, news: { enabled: true } }));
  });
  await reportNotice("remote", "shown");
  expect(popup()).toBeNull();
  expect(events()).toEqual([]);
  expect(reads().at(-1)?.[0]).toBe("/v1/hub/state?lang=es");
  expect(request).toHaveBeenCalledTimes(4);
});

it("a second window opening mid-job gets busy from its own initial snapshot and both recover without a timer", async () => {
  await render();
  expect(popup()).not.toBeNull();
  server.busy = true;
  const original = window;
  const otherWindow = new Window();
  vi.stubGlobal("window", otherWindow);
  vi.resetModules();
  const { default: SecondApp } = await import("../src/App");
  const other = document.createElement("div");
  const secondRoot = createRoot(other);
  try {
    await act(async () => secondRoot.render(createElement(SecondApp)));
    expect(reads()).toHaveLength(2);
    expect(popup(other)).toBeNull();
    expect(popup()).not.toBeNull();
    const reconnected = deferred();
    for (const target of [original, otherWindow]) {
      vi.stubGlobal("window", target);
      await act(async () => {
        window.dispatchEvent(new CustomEvent(SETTINGS_CHANGED, { detail: { changed: "everything" } }));
      });
    }
    expect(popup()).toBeNull();
    await act(async () => reconnected(Response.json(server)));
    expect(popup()).toBeNull();
    expect(popup(other)).toBeNull();
    server.busy = false;
    for (const target of [original, otherWindow]) {
      vi.stubGlobal("window", target);
      await act(async () => jobs(false));
    }
    expect(popup()).not.toBeNull();
    expect(popup(other)).not.toBeNull();
    expect(reads()).toHaveLength(6);
  } finally {
    await act(async () => secondRoot.unmount());
    vi.stubGlobal("window", original);
    await otherWindow.happyDOM.close();
  }
});
