import { readFileSync } from "node:fs";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";

vi.mock("../src/lib/api", () => ({ BASE: "http://localhost:1234" }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/components/HubTelemetryPreview", () => ({ default: () => null }));
vi.mock("../src/components/settings/PrivacyRoutes", () => ({ default: () => null }));

it("does not preconnect or load external resources in the initial HTML", () => {
  const html = readFileSync("index.html", "utf8");
  const page = new DOMParser().parseFromString(html, "text/html");
  expect(page.querySelectorAll('link[rel="preconnect"], link[rel="dns-prefetch"]')).toHaveLength(0);
  for (const element of page.querySelectorAll("script[src], link[href]")) {
    const address = new URL(element.getAttribute("src") || element.getAttribute("href")!, "http://localhost:1234");
    expect(address.origin).toBe("http://localhost:1234");
  }
});

it("preserves independent choices and rejects a stale state response after revocation", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const privacy = { telemetry: { enabled: false, acknowledged: true, disabledByEnv: false, install: null }, news: { enabled: false }, local_only: true };
  let delayed: ((response: Response) => void) | undefined;
  let delay = false;
  const requests: string[] = [];
  const transport = vi.fn(async (input: string, init?: RequestInit) => {
    const url = new URL(input);
    expect(url.hostname).toBe("localhost");
    requests.push(url.pathname);
    if (url.pathname === "/v1/hub/privacy") {
      const body = JSON.parse(String(init?.body));
      privacy.local_only = body.local_only;
      privacy.telemetry = { ...privacy.telemetry, enabled: body.telemetry };
      privacy.news = { enabled: body.news };
      return Response.json(privacy);
    }
    if (delay) return new Promise<Response>(resolve => { delayed = resolve; });
    return Response.json({ ...privacy, busy: false, privacyError: null, source: null, fetchedAt: null, lastError: null, items: [] });
  });
  vi.stubGlobal("fetch", transport);
  const hub = await import("../src/lib/studioHub");
  const { HubPrivacyChoices } = await import("../src/components/settings/PrivacySection");
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  try {
    await act(async () => { root.render(createElement(HubPrivacyChoices, { networkOnly: true })); });
    expect(container.querySelectorAll('input[type="checkbox"]')).toHaveLength(1);
    expect(container.textContent).toContain("fk071.localOnly");
    const local = container.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    expect(local.checked).toBe(true);
    await act(async () => { local.click(); });
    expect(local.checked).toBe(false);
    expect(privacy.telemetry.enabled).toBe(false);
    expect(privacy.news.enabled).toBe(false);
    delay = true;
    act(() => hub.hubChanged());
    delay = false;
    await act(async () => { local.click(); });
    expect(local.checked).toBe(true);
    await act(async () => { delayed!(Response.json({ ...privacy, local_only: false, busy: false, privacyError: null, source: null, fetchedAt: null, lastError: null, items: [] })); });
    expect(local.checked).toBe(true);
    expect(requests).not.toContain("/setup/catalogue/check");
    expect(requests).not.toContain("/setup/catalogue/refresh");
  } finally {
    await act(async () => root.unmount());
    container.remove();
    vi.unstubAllGlobals();
  }
});
