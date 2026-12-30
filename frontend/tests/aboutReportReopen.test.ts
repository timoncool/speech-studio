// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";

vi.hoisted(() => { vi.stubGlobal("fetch", vi.fn(async () => new Response(null, { status: 204 }))); });
vi.mock("react-i18next", async importOriginal => ({ ...await importOriginal<typeof import("react-i18next")>(), useTranslation: () => ({ t: translate, i18n: { language: "en" } }) }));
const translate = (key: string) => key;
vi.mock("../src/lib/api", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/api")>(),
  api: { setupStatus: async () => ({ gpu: null }), appPaths: async () => ({}) },
}));
const { default: AboutSection } = await import("../src/components/settings/AboutSection");

it("reopens the report from About after cancellation, retaining the unsent draft and restoring focus", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("__APP_VERSION__", "1.0.0");
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  try {
    await act(async () => root.render(createElement(AboutSection)));
    const launch = Array.from(container.querySelectorAll("button")).find(b => b.textContent === "prefs.reportProblem")!;
    launch.focus();
    await act(async () => launch.click());
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    const field = container.querySelector("textarea")!;
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, "An unsent problem report");
    await act(async () => field.dispatchEvent(new Event("input", { bubbles: true })));
    const close = container.querySelector<HTMLButtonElement>('button[aria-label="a11y.close"]')!;
    await act(async () => close.click());
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(document.activeElement).toBe(launch);
    await act(async () => launch.click());
    expect(container.querySelector("textarea")?.value).toBe("An unsent problem report");
    expect(document.activeElement).toBe(container.querySelector('button[aria-label="a11y.close"]'));
  } finally {
    await act(async () => root.unmount());
    container.remove();
    vi.unstubAllGlobals();
  }
});
