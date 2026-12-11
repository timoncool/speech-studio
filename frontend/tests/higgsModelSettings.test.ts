import { act, createElement, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import HiggsModel from "../src/components/setup/HiggsModel";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

const roots: ReturnType<typeof createRoot>[] = [];
const containers: HTMLDivElement[] = [];

function mount(element: ReturnType<typeof createElement>) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  roots.push(root);
  containers.push(container);
  act(() => root.render(element));
  return container;
}

afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  for (const container of containers.splice(0)) container.remove();
});

describe("Higgs model control in Settings → Models → Voicing", () => {
  it("reflects the path when settings load after the section opens, then clears it", async () => {
    const saved = "D:\\models\\higgs-custom";
    const onSave = vi.fn();
    let setPath!: (value: string) => void;
    function SettingsHarness() {
      const [path, updatePath] = useState("");
      setPath = updatePath;
      return createElement(HiggsModel, {
        key: path,
        path,
        onSave: async (value: string) => { onSave(value); updatePath(value); },
        onClear: async () => updatePath("none"),
      });
    }
    const container = mount(createElement(SettingsHarness));
    const input = container.querySelector<HTMLInputElement>("input[aria-label='settings.higgsModel']")!;
    expect(input.value).toBe("");

    await act(async () => setPath(saved));
    const savedInput = container.querySelector<HTMLInputElement>("input[aria-label='settings.higgsModel']")!;
    expect(savedInput.value).toBe(saved);
    await act(async () => container.querySelectorAll("button")[0].click());
    expect(onSave).toHaveBeenCalledWith(saved);
    await act(async () => container.querySelectorAll("button")[1].click());
    expect(container.querySelector<HTMLInputElement>("input[aria-label='settings.higgsModel']")!.value).toBe("");
    expect(container.querySelectorAll("button")).toHaveLength(1);
  });

  it("is connected to ModelsSection and exposes the saved path and apply action", async () => {
    const { readFileSync } = await import("node:fs");
    const source = readFileSync(new URL("../src/components/setup/ModelsSection.tsx", import.meta.url), "utf8");
    expect(source).toContain('import HiggsModel from "./HiggsModel"');
    expect(source).toContain('<HiggsModel path={selv("higgs_model")}');

    const path = "D:\\models\\higgs-custom";
    const onSave = vi.fn();
    const onClear = vi.fn();
    const container = mount(createElement(HiggsModel, { path, onSave, onClear }));
    const input = container.querySelector<HTMLInputElement>("input[aria-label='settings.higgsModel']")!;
    expect(input.value).toBe(path);

    await act(async () => {
      input.value = "  D:\\models\\higgs-next  ";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      container.querySelector<HTMLButtonElement>("button")!.click();
    });
    expect(onSave).toHaveBeenCalledWith("D:\\models\\higgs-next");
  });

  it("clears the selected path and shows a rejected selection error", async () => {
    const onClear = vi.fn();
    const container = mount(createElement(HiggsModel, {
      path: "D:\\models\\higgs-custom",
      onSave: async () => { throw new Error("folder must contain one GGUF"); },
      onClear,
    }));
    const input = container.querySelector<HTMLInputElement>("input[aria-label='settings.higgsModel']")!;
    await act(async () => {
      input.value = "D:\\models\\invalid";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      container.querySelector<HTMLButtonElement>("button")!.click();
    });
    expect(container.querySelector("[role='alert']")?.textContent).toBe("folder must contain one GGUF");

    await act(async () => container.querySelectorAll("button")[1].click());
    expect(onClear).toHaveBeenCalledOnce();
    expect(input.value).toBe("");
  });
});
