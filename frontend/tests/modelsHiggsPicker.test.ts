import { createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import ModelsSection from "../src/components/setup/ModelsSection";
import { act_ } from "./support/mount";

vi.mock("react-i18next", async (importOriginal) => ({
  ...await importOriginal<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));

afterEach(() => { vi.unstubAllGlobals(); });

it("shows the persisted custom Higgs path and applies or clears it from Voicing settings", async () => {
  const existing = "C:\\Models\\Existing Higgs";
  const replacement = "D:\\Models\\Merged Higgs";
  const selections: Array<{ key: string; value: string }> = [];
  let current = existing;
  let resolveCapabilities!: () => void;
  const capabilitiesReady = new Promise<void>((resolve) => { resolveCapabilities = resolve; });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const path = new URL(input instanceof Request ? input.url : String(input), window.location.href).pathname;
    if (path === "/engine/capabilities") {
      await capabilitiesReady;
      return Response.json({ selection: { tts_provider: "local", higgs_model: current } });
    }
    if (path === "/setup/status") return Response.json({
      components: [], active: null, gpu: { cards: [], cudaBuild: null, cuda13Ok: false },
    });
    if (path === "/engine/select" && init?.method === "POST") {
      const selection = JSON.parse(String(init.body)) as { key: string; value: string };
      selections.push(selection);
      current = selection.value;
      return Response.json({ higgs_model: current });
    }
    return Response.json({});
  }));

  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  const input = () => container.querySelector<HTMLInputElement>('input[placeholder="settings.higgsModelPlaceholder"]');
  const button = (key: string) => [...container.querySelectorAll("button")]
    .find((item) => item.textContent === key);

  try {
    await act_(() => root.render(createElement(ModelsSection)));
    expect(container.textContent).toContain("settings.roleTts");
    expect(input()).not.toBeNull(); // Setup is loaded, but capabilities are deliberately still in flight.
    expect(input()?.value).toBe("");
    await act_(async () => { resolveCapabilities(); });
    expect(input()?.value).toBe(existing);

    await act_(() => {
      const field = input()!;
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(field, "  " + replacement + "  ");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const apply = button("settings.higgsModelApply");
    expect(apply).toBeDefined();
    expect(apply?.disabled).toBe(false);
    await act_(() => { apply!.click(); });
    expect(selections).toEqual([{ key: "higgs_model", value: replacement }]);
    expect(input()?.value).toBe(replacement);

    const clear = button("settings.higgsModelClear");
    expect(clear).toBeDefined();
    await act_(() => { clear!.click(); });
    expect(selections).toEqual([{ key: "higgs_model", value: replacement }, { key: "higgs_model", value: "none" }]);
    expect(input()?.value).toBe("");
    expect(button("settings.higgsModelClear")).toBeUndefined();
  } finally {
    resolveCapabilities();
    await act_(() => root.unmount());
    container.remove();
  }
});
