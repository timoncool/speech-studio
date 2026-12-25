import { createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import PrivacySection from "../src/components/settings/PrivacySection";
import WhatsNew from "../src/components/WhatsNew";
import bundled from "../src/data/news.json";
import { act_ } from "./support/mount";

vi.mock("../src/components/settings/PrivacyRoutes", () => ({ default: () => null }));
vi.mock("react-i18next", async (original) => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));

it("keeps bundled news visible while external news is independently enabled and revoked", async () => {
  let externalNews = false;
  let failState = false;
  const changes: string[] = [];
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    const path = new URL(url, window.location.href).pathname;
    if (path === "/v1/hub/state") return failState ? new Response(null, { status: 503 }) : Response.json({
      externalNews,
      telemetry: { enabled: false, acknowledged: true },
      items: [{ id: "remote", kind: "news", eligible: true, content: { en: { title: "Remote headline", body: "News", buttons: [] } } }],
    });
    if (path === "/v1/hub/notices/remote/shown") return Response.json({ ok: true });
    changes.push(path);
    externalNews = JSON.parse(String(init?.body)).enabled;
    return Response.json({ externalNews });
  });
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  try {
    await act_(() => root.render(createElement("div", null, createElement(PrivacySection), createElement(WhatsNew))));
    const boxes = container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
    expect(boxes).toHaveLength(2);
    await act_(() => container.querySelector<HTMLButtonElement>('button[title="news.title"]')!.click());
    expect(container.textContent).toContain(bundled[0].title.en);
    expect(container.textContent).not.toContain("Remote headline");
    expect(container.textContent).not.toContain("hub.refresh");
    expect(changes).toEqual([]);
    await act_(() => boxes[1].click());
    expect(container.textContent).toContain("Remote headline");
    expect(container.textContent).toContain("hub.refresh");
    expect(boxes[0].checked).toBe(false);
    failState = true;
    await act_(() => boxes[1].click());
    expect(boxes[1].checked).toBe(false);
    expect(container.textContent).not.toContain("Remote headline");
    expect(container.textContent).toContain(bundled[0].title.en);
    expect(changes).toEqual(["/v1/hub/external-news", "/v1/hub/external-news"]);
  } finally {
    await act_(() => root.unmount());
    container.remove();
    vi.unstubAllGlobals();
  }
});
