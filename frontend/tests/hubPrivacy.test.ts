import { act, createElement, type ComponentType, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { hubChanged, hubMediaUrl, openNews, reportNotice, type HubState } from "../src/lib/studioHub";

const setup = vi.hoisted(() => ({
  download: vi.fn(), stage: vi.fn(), ready: false, language: "en",
}));
vi.mock("../src/lib/api", () => ({ BASE: "", api: { setupDownload: setup.download } }));
vi.mock("../src/store", () => ({ useStore: () => setup.stage }));
vi.mock("motion/react", () => ({ motion: { div: ({ children }: { children: ReactNode }) => children } }));
vi.mock("react-i18next", async original => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: setup.language } }),
  Trans: () => null,
}));
vi.mock("../src/components/settings/PrivacyRoutes", () => ({ default: () => null }));
vi.mock("../src/components/GpuNotice", () => ({ default: () => null }));
vi.mock("../src/components/DownloadProgress", () => ({ default: () => null }));
vi.mock("../src/components/ModelsFolder", () => ({ default: () => null }));
vi.mock("../src/components/cloud/CloudKeyTabs", () => ({ default: () => null }));
vi.mock("../src/components/setup/PresetsSection", () => ({ default: () => null }));
vi.mock("../src/lib/setupText", () => ({ useDownloadErrorText: () => String }));
vi.mock("../src/lib/format", () => ({ fmtBytes: String }));
vi.mock("../src/lib/programs", () => ({ takenFromLabel: vi.fn() }));
vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));
vi.mock("../src/lib/useSetupStatus", () => ({
  useSetupStatus: () => ({
    refresh: vi.fn(),
    status: {
      ready: setup.ready, updates: [],
      components: setup.ready ? [] : [{ id: "demo", name: "demo", requirement: "required",
        delivery: "download", size: 10, bytesOnDisk: 0, spaceNeeded: 10 }],
    },
  }),
}));

type Screen = { default: ComponentType };
const { default: Settings } = await vi.importActual<Screen>("../src/components/settings/PrivacySection.tsx");
const { default: FirstRun } = await vi.importActual<Screen>("../src/components/setup/FirstRun.tsx");
const { default: WhatsNew } = await vi.importActual<Screen>("../src/components/WhatsNew.tsx");
const external = "https://example.invalid/image";
function response(telemetry = false, news = false, disabledByEnv = false, local_only = true): HubState {
  return {
    local_only, busy: false, source: null, fetchedAt: null, lastError: null,
    telemetry: { enabled: telemetry, acknowledged: true, disabledByEnv, install: null },
    news: { enabled: news }, privacyError: null,
    items: [{ id: disabledByEnv ? "remote-dnt" : "remote", kind: "news", eligible: true, image: external,
      priority: 1, date: "2026-01-01", dismissible: false, theme: null, ad: null,
      rules: { delay_s: 0, views: ["news"] },
      content: { en: { title: "remote", body: "body", buttons: [] } } }],
  };
}

const request = vi.fn<typeof fetch>();
let root: Root;
let container: HTMLElement;
let server: ReturnType<typeof response>;
let sequence = 0;
beforeEach(() => {
  setup.language = "en-x-" + ++sequence;
  setup.ready = false;
  server = response();
  request.mockReset().mockImplementation(async (url, init) => {
    if (url === "/v1/hub/privacy" && init?.method === "POST") {
      const body = JSON.parse(String(init.body));
      server = response(body.telemetry, body.news, server.telemetry.disabledByEnv, body.local_only);
      return Response.json({ telemetry: server.telemetry, news: server.news, local_only: server.local_only });
    }
    if (url === "/v1/hub/state?lang=" + setup.language && !init) return Response.json(server);
    if (url === "/v1/hub/notices/" + server.items[0].id + "/shown" && init?.method === "POST") return Response.json({ ok: true });
    if (url === "/v1/hub/notices/remote/clicked?button=b0" && init?.method === "POST") return Response.json({ ok: true });
    throw new Error("Unexpected request: " + url);
  });
  vi.stubGlobal("fetch", request);
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});
async function render(Page: ComponentType = Settings) {
  await act(async () => root.render(createElement("div", null, createElement(Page), createElement(WhatsNew))));
}
function boxes() {
  return Array.from(container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]'));
}
function button(key: string) {
  return Array.from(container.querySelectorAll("button")).find(element => element.textContent?.startsWith(key))!;
}
function writes() {
  return request.mock.calls.filter(([, init]) => init?.method === "POST")
    .map(([url, init]) => [url, init?.body === undefined ? undefined : JSON.parse(String(init.body))]);
}

it.each([false, true])("shows only statistics on setup and keeps news in settings (%s)", async disabled => {
  server = response(false, false, disabled);
  server.telemetry.acknowledged = false;
  await render(FirstRun);
  expect(container.textContent).not.toContain("fk071.localOnly");
  expect(boxes().at(-1)?.checked).toBe(!disabled);
  expect(writes()).toEqual([["/v1/hub/privacy", { initial: true, telemetry: !disabled, news: true, local_only: false }]]);
  if (!disabled) await act(async () => boxes().at(-1)!.click());
  setup.language = "ru";
  await render(Settings);
  expect(request.mock.calls.at(-1)?.[0]).toBe("/v1/hub/state?lang=ru");
  expect(boxes().map(box => box.checked)).toEqual([false, true]);
  await act(async () => boxes()[1].click());
  expect(boxes().map(box => box.checked)).toEqual([false, false]);
  expect(writes()).toHaveLength(disabled ? 2 : 3);
});

it("posts independent privacy choices only on explicit changes", async () => {
  await render();
  expect(request.mock.calls).toEqual([["/v1/hub/state?lang=" + setup.language, undefined]]);
  expect(boxes().map(box => box.checked)).toEqual([false, false]);
  expect(button("hub.refresh").disabled).toBe(true);
  for (const [index, local_only, telemetry, news] of [
    [0, true, true, false],
    [1, true, true, true],
    [0, true, false, true],
    [1, true, false, false],
    [1, true, false, true],
    [1, true, false, false],
  ] as const) {
    await act(async () => boxes()[index].click());
    expect(writes().at(-1)).toEqual(["/v1/hub/privacy", { telemetry, news, local_only }]);
    expect(boxes().map(box => box.checked)).toEqual([telemetry, news]);
    expect(button("hub.refresh").disabled).toBe(!news);
  }
  expect(writes()).toHaveLength(6);
});

it.each([false, true])("keeps saved opt-outs on download or continue (ready=%s)", async ready => {
  setup.ready = ready;
  await render(FirstRun);
  expect(boxes().at(-1)?.checked).toBe(false);
  await act(async () => button(ready ? "setup.continue" : "setup.download").click());
  if (ready) expect(setup.stage).toHaveBeenCalledWith("ready");
  else expect(setup.download).toHaveBeenCalledWith(["demo"]);
  expect(writes()).toEqual([]);
  await render(Settings);
  expect(boxes().map(box => box.checked)).toEqual([false, false]);
  await act(async () => boxes().at(-1)!.click());
  expect(writes()).toEqual([["/v1/hub/privacy", { telemetry: false, news: true, local_only: true }]]);
});

it.each(["legacy", "missing local_only", "error", "offline"])("fails closed on %s and retries the GET", async problem => {
  const data = response(true, true);
  request.mockResolvedValueOnce(problem === "offline" ? new Response(null, { status: 503 }) :
    problem === "missing local_only" ? Response.json({ ...data, local_only: undefined }) :
    Response.json(problem === "legacy" ? { telemetry: data.telemetry, items: data.items } : { ...data, privacyError: "invalid" }));
  await render();
  expect(container.textContent).toContain("hub.consentUnavailable");
  expect(boxes().every(box => box.disabled)).toBe(true);
  expect(boxes().map(box => box.checked)).toEqual([false, false]);
  await act(async () => openNews());
  expect(container.querySelector("img")).toBeNull();
  expect(hubMediaUrl(external)).not.toBe(external);
  await act(async () => button("url.retry").click());
  expect(boxes().every(box => !box.disabled)).toBe(true);
  expect(writes()).toEqual([]);
});

it("honours DNT without disabling news", async () => {
  server = response(true, false, true);
  await render();
  expect(boxes()[0].disabled).toBe(true);
  expect(boxes()[0].checked).toBe(false);
  await act(async () => openNews());
  expect(container.querySelector("img")).toBeNull();
  expect(hubMediaUrl(external)).toBe("about:blank");
  const get = ["/v1/hub/state?lang=" + setup.language, undefined];
  expect(request.mock.calls).toEqual([get]);
  let confirm!: (r: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { confirm = resolve; }));
  await act(async () => boxes()[1].click());
  expect(writes()).toEqual([["/v1/hub/privacy", { telemetry: false, news: true, local_only: true }]]);
  expect(container.querySelector("img")).toBeNull();
  expect(hubMediaUrl(external)).toBe("about:blank");
  server = response(true, true, true);
  await act(async () => confirm(Response.json(server)));
  expect(container.querySelector("img")?.src).toBe(external);
  expect(boxes()[0].checked).toBe(false);
  expect(boxes()[0].disabled).toBe(true);
  expect(request.mock.calls).toEqual([
    get, ["/v1/hub/privacy", expect.objectContaining({ method: "POST" })], get,
    ["/v1/hub/notices/remote-dnt/shown", { method: "POST" }],
  ]);
  await act(async () => reportNotice("remote-dnt", "clicked", "b0"));
  expect(writes()).toHaveLength(2);
});

it("reports clicks only after the server confirms telemetry", async () => {
  server = response(false, true);
  await render();
  await act(async () => reportNotice("remote", "clicked", "b0"));
  expect(writes()).toEqual([]);
  let confirm!: (r: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { confirm = resolve; }));
  await act(async () => boxes()[0].click());
  expect(boxes()[0].checked).toBe(false);
  await act(async () => reportNotice("remote", "clicked", "b0"));
  expect(writes()).toEqual([["/v1/hub/privacy", { telemetry: true, news: true, local_only: true }]]);
  server = response(true, true);
  await act(async () => confirm(Response.json(server)));
  expect(boxes()[0].checked).toBe(true);
  await act(async () => reportNotice("remote", "clicked", "b0"));
  expect(writes()).toHaveLength(2);
  expect(writes().at(-1)).toEqual(["/v1/hub/notices/remote/clicked?button=b0", undefined]);
});

it("never displays a refused opt-in and retries the requested choice", async () => {
  await render();
  request.mockResolvedValueOnce(new Response(null, { status: 403 }));
  await act(async () => boxes()[0].click());
  expect(boxes()[0].checked).toBe(false);
  expect(container.textContent).toContain("hub.saveFailed");
  await act(async () => button("url.retry").click());
  expect(boxes()[0].checked).toBe(true);
  expect(writes()).toHaveLength(2);
});

it("serializes rapid input and ignores an old GET across language and screen changes", async () => {
  await render();
  let finishRead!: (r: Response) => void;
  let finishWrite!: (r: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { finishRead = resolve; }));
  hubChanged();
  request.mockReturnValueOnce(new Promise(resolve => { finishWrite = resolve; }));
  await act(async () => boxes()[0].click());
  expect(boxes().every(box => box.disabled)).toBe(true);
  boxes()[1].click();
  setup.language = "fr";
  setup.ready = true;
  await render(FirstRun);
  server = response(true, false);
  await act(async () => finishWrite(Response.json(server)));
  await act(async () => finishRead(Response.json(response(false, true))));
  expect(writes()).toHaveLength(1);
  expect(boxes().map(box => box.checked)).toEqual([true]);
  expect(request.mock.calls.at(-1)?.[0]).toBe("/v1/hub/state?lang=fr");
});

it("drops cached images immediately and ignores a late feed even after a failed revoke", async () => {
  server = response(true, true);
  await render();
  await act(async () => openNews());
  expect(container.querySelector("img")?.src).toBe(external);
  expect(writes()).toEqual([["/v1/hub/notices/remote/shown", undefined]]);
  let finish!: (r: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  hubChanged();
  expect(request.mock.calls.at(-1)).toEqual(["/v1/hub/state?lang=" + setup.language, undefined]);
  let refuse!: (r: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { refuse = resolve; }));
  await act(async () => boxes()[1].click());
  const revoke = ["/v1/hub/privacy", { telemetry: true, news: false, local_only: true }];
  expect(writes().at(-1)).toEqual(revoke);
  expect(container.querySelector("img")).toBeNull();
  expect(hubMediaUrl(external)).toBe("about:blank");
  await act(async () => refuse(new Response(null, { status: 500 })));
  expect(container.querySelector("img")).toBeNull();
  await act(async () => finish(Response.json(server)));
  expect(container.querySelector("img")).toBeNull();
  expect(hubMediaUrl(external)).not.toBe(external);
  expect(boxes().map(box => box.checked)).toEqual([true, false]);
  await act(async () => button("url.retry").click());
  expect(writes().slice(1)).toEqual([revoke, revoke]);
  expect(request.mock.calls.at(-1)).toEqual(["/v1/hub/state?lang=" + setup.language, undefined]);
  expect(server.news.enabled).toBe(false);
  expect(container.querySelector("img")).toBeNull();
});
