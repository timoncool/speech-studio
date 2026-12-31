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
  getCoded: async () => ({ text: "Private diagnostic details", report: { gpu: { name: "RTX 4090" } } }),
}));
const { default: AboutSection } = await import("../src/components/settings/AboutSection");

const { default: ErrorNote } = await import("../src/components/ErrorNote");
const { default: DiagnosticsPanel } = await import("../src/components/settings/DiagnosticsPanel");

it.each(["error", "diagnostics"])("opens the same report dialog from %s without copying private diagnostics into a URL", async entry => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("__APP_VERSION__", "1.0.0");
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  try {
    await act(async () => root.render(entry === "error"
      ? createElement(ErrorNote, { text: "Private diagnostic details" })
      : createElement(DiagnosticsPanel)));
    const launch = container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!;
    expect(launch.textContent).toBe("diag.report");
    launch.focus();
    await act(async () => launch.click());
    const form = document.querySelector<HTMLFormElement>('form[role="dialog"]')!;
    expect(form.textContent).not.toContain("Private diagnostic details");
    expect(form.querySelector("textarea")?.value).toBe("");
    const link = form.querySelector("a")!;
    expect(new URL(link.href).searchParams.get("template")).toBe("1-bug.yml");
    expect(new URL(link.href).searchParams.has("what")).toBe(false);
    const controls = form.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
    expect(controls[0].checked).toBe(true);
    expect(controls[1].checked).toBe(true);
    expect(link.href).not.toContain("Private");
    expect(new URL(link.href).searchParams.get("gpu")).toBe(entry === "diagnostics" ? "RTX 4090" : null);
    await act(async () => controls[1].click());
    expect(link.href).toBe("https://github.com/timoncool/speech-studio/issues/new?template=1-bug.yml");
    await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    expect(form.isConnected).toBe(false);
    expect(document.activeElement).toBe(launch);
  } finally {
    await act(async () => root.unmount());
    container.remove();
    vi.unstubAllGlobals();
  }
});

it("reopens the report from About after cancellation, retaining the unsent draft and restoring focus", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("__APP_VERSION__", "1.0.0");
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  try {
    await act(async () => root.render(createElement(AboutSection)));
    const addresses = Array.from(container.querySelectorAll("a"), link => link.href);
    expect(addresses).toEqual(expect.arrayContaining([
      "https://github.com/timoncool/speech-studio", "https://github.com/timoncool",
      "https://t.me/nerual_dreming", "https://t.me/neuroport", "https://x.com/nerualdreming",
      "https://app.lava.top/products/b2b5622d-76aa-4f3f-a551-863974877dc5/46fa7e6f-7a34-4c7c-b171-fab47d03eae0?currency=USD",
      "https://boosty.to/neuro_art", "https://timoncool.github.io/speech-studio/donate.html?from=app&lang=en",
    ]));
    expect(addresses.filter(url => url.includes("app.lava.top"))).toHaveLength(1);
    const launch = Array.from(document.body.querySelectorAll("button")).find(b => b.textContent === "prefs.reportProblem")!;
    launch.focus();
    await act(async () => launch.click());
    expect(document.body.querySelector('[role="dialog"]')).not.toBeNull();
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    const field = document.body.querySelector("textarea")!;
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, "An unsent problem report");
    await act(async () => field.dispatchEvent(new Event("input", { bubbles: true })));
    const close = document.body.querySelector<HTMLButtonElement>('button[aria-label="a11y.close"]')!;
    await act(async () => close.click());
    expect(document.body.querySelector('[role="dialog"]')).toBeNull();
    expect(document.activeElement).toBe(launch);
    await act(async () => launch.click());
    expect(document.body.querySelector("textarea")?.value).toBe("An unsent problem report");
    expect(document.activeElement).toBe(document.body.querySelector('button[aria-label="a11y.close"]'));
  } finally {
    await act(async () => root.unmount());
    container.remove();
    vi.unstubAllGlobals();
  }
});
