// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import HiggsModel from "../src/components/setup/HiggsModel";
import type { Capabilities, Selection } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { mount } from "./support/mounted";

vi.hoisted(() => {
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    if (input === "/settings/ui-lang" && init.method === "PUT") return Response.json({ ok: true });
    throw new Error(`Unexpected initial request: ${input}`);
  });
});

const capabilities: Capabilities = {
  device: "cpu", tts_quant: "q8_0", asr_model: "parakeet", asr_label: "Parakeet",
  ffmpeg: true, languages: ["ru"], voice_modes: ["clone"],
};
const saved = { higgs_model: "D:\\Модели\\Higgs", higgs_model_error: "Directory missing" };

afterEach(() => { vi.unstubAllGlobals(); });

async function editor(initial: Capabilities | null) {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const confirmed: Selection[] = [];
  const view = (data: Capabilities | null) => createElement(HiggsModel, {
    capabilities: data, loadError: null,
    onReload: () => { throw new Error("Unexpected reload"); },
    onConfirmed: (selection) => { confirmed.push(selection); },
  });
  const { container, rerender } = await mount(view(initial));
  const button = (key: "settings.higgsModelApply" | "settings.higgsModelClear") => Array.from(container.querySelectorAll("button"))
    .find((item) => item.textContent === i18n.t(key))!;
  const input = container.querySelector("input")!;
  return {
    input, confirmed, container,
    apply: button("settings.higgsModelApply"), clear: button("settings.higgsModelClear"),
    output: () => container.querySelector("output")?.textContent,
    load: (selection: Selection) => rerender(view({ ...capabilities, selection })),
    type: (value: string) => act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }),
  };
}

describe("external Higgs model settings", () => {
  it("distinguishes pending capabilities from no explicit selection and never applies the clear token", async () => {
    const ui = await editor(null);
    expect(ui.output()).toBeUndefined();
    expect(ui.apply.disabled).toBe(true);
    await ui.load({});
    expect(ui.output()).toBe(i18n.t("listen.watchNoFolder"));
    await ui.load({ higgs_model: "none" });
    expect(ui.input.value).toBe("");
    expect(ui.clear.disabled).toBe(true);
    await ui.type(" none ");
    expect(ui.apply.disabled).toBe(true);
    await ui.type("   ");
    expect(ui.apply.disabled).toBe(true);
  });

  it("hydrates an untouched draft but keeps a new edit across a late snapshot, including an explicit empty edit", async () => {
    const ui = await editor(null);
    await ui.load(saved);
    expect(ui.output()).toBe(saved.higgs_model);
    expect(ui.input.value).toBe(saved.higgs_model);
    expect(ui.container.querySelector('[role="alert"]')?.textContent).toBe(saved.higgs_model_error);
    expect(ui.clear.disabled).toBe(false);
    await ui.type("E:\\New");
    await ui.load({ higgs_model: "E:\\Other" });
    expect(ui.output()).toBe("E:\\Other");
    expect(ui.input.value).toBe("E:\\New");
    await ui.type("");
    await ui.load(saved);
    expect(ui.input.value).toBe("");
    expect(ui.apply.disabled).toBe(true);
  });

  it("keeps both errors and the draft on refusal, then follows the confirmed clear response", async () => {
    const ui = await editor({ ...capabilities, selection: saved });
    await ui.type("D:\\Edited");
    vi.stubGlobal("fetch", async () => Response.json({ detail: "Write denied" }, { status: 403 }));
    await act(async () => ui.clear.click());
    expect(ui.confirmed).toEqual([]);
    expect(ui.output()).toBe(saved.higgs_model);
    expect(ui.container.textContent).toContain(saved.higgs_model_error);
    expect(ui.container.textContent).toContain("Write denied");
    expect(ui.input.value).toBe("D:\\Edited");
    expect(ui.clear.disabled).toBe(false);
    vi.stubGlobal("fetch", async () => Response.json({ tts: "q8_0" }));
    await act(async () => ui.clear.click());
    expect(ui.confirmed).toEqual([{ tts: "q8_0" }]);
    await ui.load(ui.confirmed[0]);
    expect(ui.input.value).toBe("");
    expect(ui.output()).toBe(i18n.t("listen.watchNoFolder"));
    expect(ui.container.querySelector('[role="alert"]')).toBeNull();
  });
});
