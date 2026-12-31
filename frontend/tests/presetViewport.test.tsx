import { act } from "react";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import SettingsModal from "../src/components/settings/SettingsModal";
import PresetsSection from "../src/components/setup/PresetsSection";
import { api, SELECTION_CHANGED } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { SETTINGS_CHANGED } from "../src/lib/mcpBridge";
import { setUiScale } from "../src/lib/uiScale";
import { mount } from "./support/mounted";

vi.hoisted(() => {
  vi.stubGlobal("fetch", async (url: string) => {
    if (url !== "/settings/ui-lang") throw new Error(`Unexpected request: ${url}`);
    return new Response(null, { status: 204 });
  });
});

const originalLanguage = i18n.language;
const gpuName = "NVIDIA GeForce RTX 4090 Laptop GPU SuperLongUnbrokenHardwareIdentifier";
const title = "Пользовательский пресет для очень длинного названия оборудования";
const subtitle = "Настрою каждый этап обработки звука и выберу подходящие модели самостоятельно";
const hardware = { gpuName, hasGpu: true, totalVramGb: 16, totalRamGb: 32, recommended: "gpu", reason: "" };
const presets = [
  { id: "gpu", title: "Локальный", subtitle: "Видеокарта" },
  { id: "cpu", title: "Локальный", subtitle: "Процессор" },
  { id: "custom", title, subtitle },
];
const models = <SettingsModal target="models" request={1} onClose={vi.fn()}
  panes={{ models: <PresetsSection />, cloud: null, network: null }} />;

function field(container: HTMLElement) {
  expect(container.querySelectorAll("select")).toHaveLength(1);
  const select = container.querySelector("select")!;
  const label = container.querySelector("label")!;
  expect(label.textContent).toBe(i18n.t("hwPreset.title"));
  expect(label.htmlFor).not.toBe("");
  expect(document.getElementById(label.htmlFor)).toBe(select);
  return select;
}

async function choose(select: HTMLSelectElement, id: string) {
  const calls = vi.mocked(api.applyPreset).mock.calls.length;
  await act(async () => {
    select.value = id;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(api.applyPreset).toHaveBeenCalledTimes(calls);
  const preview = document.querySelector('[role="status"]')!;
  expect(preview.textContent).toContain(presets.find(p => p.id === id)!.subtitle);
  const apply = preview.nextElementSibling as HTMLButtonElement;
  expect(apply.textContent).toBe(i18n.t("uxcomponents.apply"));
  await act(async () => apply.click());
  expect(api.applyPreset).toHaveBeenCalledTimes(calls + 1);
}

describe("hardware preset card", () => {
  let data: Awaited<ReturnType<typeof api.hwPresets>>;
  beforeEach(async () => {
    await i18n.changeLanguage("ru");
    data = { hardware, presets, current: "custom" };
    vi.spyOn(api, "hwPresets").mockImplementation(async () => data);
    vi.spyOn(api, "applyPreset").mockImplementation(async (id) => {
      window.dispatchEvent(new Event(SELECTION_CHANGED));
      return { ok: true, id, applied: [] };
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
    document.documentElement.style.zoom = "";
    localStorage.removeItem("speech-studio:uiScale");
  });

  afterAll(async () => {
    await i18n.changeLanguage(originalLanguage);
    vi.unstubAllGlobals();
  });

  it("wraps the selection outside the native line", async () => {
    const { container } = await mount(models);
    const dialog = container.querySelector<HTMLElement>('[role="dialog"]')!;
    const select = field(dialog);
    expect(select.value).toBe("custom");
    expect(Array.from(select.options, (option) => option.text)).toEqual(["Локальный ★", "Локальный", title]);
    const row = select.parentElement!;
    const summary = select.previousElementSibling!;
    expect(summary.textContent).toContain(`${gpuName} · 16 ГБ VRAM`);
    expect(summary.textContent).toContain(title);
    expect(summary.textContent).toContain(subtitle);
    expect(summary.querySelector(".truncate, .break-all, .whitespace-nowrap")).toBeNull();
    expect(summary.closest(".wrap-anywhere")).not.toBeNull();
    expect(row.parentElement!.classList.contains("@container")).toBe(true);
    expect(Array.from(row.classList)).toEqual(expect.arrayContaining(["flex-col", "@[420px]:flex-row"]));
    expect(Array.from(select.classList)).toEqual(expect.arrayContaining(["min-w-0", "w-full", "max-w-full", "@[420px]:max-w-[45%]", "focus-visible:outline-2"]));
    expect(select.classList.contains("shrink-0")).toBe(false);
    expect(api.applyPreset).not.toHaveBeenCalled();
  });

  it("keeps both fields on resize and zoom", async () => {
    setUiScale(100);
    const onApplied = vi.fn();
    const setup = await mount(<PresetsSection onApplied={onApplied} />);
    const settings = await mount(models);
    const fields = [setup, settings].map(({ container }) => field(container));
    expect(fields[0].id).not.toBe(fields[1].id);
    for (const [index, { container }] of [setup, settings].entries()) {
      const select = fields[index];
      select.focus();
      for (const [width, scale] of [[375, 150], [1440, 100]]) {
        await act(async () => {
          container.style.width = `${width}px`;
          window.dispatchEvent(new Event("resize"));
          setUiScale(scale);
          await i18n.changeLanguage(scale === 150 ? "ru" : "en");
        });
        expect(field(container)).toBe(select);
        expect(document.activeElement).toBe(select);
        expect(select.value).toBe("custom");
      }
    }
    expect(api.applyPreset).not.toHaveBeenCalled();
    expect(onApplied).not.toHaveBeenCalled();
  });

  it("refreshes CPU and RAM on reopen", async () => {
    const { container, rerender } = await mount(models);
    data = { ...data, current: "cpu", hardware: { ...hardware, hasGpu: false, recommended: "cpu" } };
    await act(async () => { window.dispatchEvent(new Event(SETTINGS_CHANGED)); });
    const select = field(container);
    expect(select.value).toBe("cpu");
    expect(select.previousElementSibling!.textContent).toContain(i18n.t("hwPreset.noGpu"));
    expect(select.previousElementSibling!.textContent).toContain("Процессор");
    expect(select.options[1].text).toBe("Локальный ★");
    await rerender(null);
    data = { ...data, current: "", presets: [] };
    await rerender(models);
    expect(field(container).previousElementSibling!.textContent).toContain("ОЗУ 32 ГБ");
    expect(api.hwPresets).toHaveBeenCalledTimes(3);
    expect(api.applyPreset).not.toHaveBeenCalled();
  });

  it("applies by id once after success", async () => {
    data = { ...data, current: "gpu" };
    const onApplied = vi.fn();
    const { container } = await mount(<PresetsSection onApplied={onApplied} />);
    const select = field(container);
    let finish!: () => void;
    const pending = new Promise<void>((resolve) => { finish = resolve; });
    vi.mocked(api.applyPreset).mockImplementationOnce(async (id) => {
      await pending;
      data = { ...data, current: id };
      window.dispatchEvent(new Event(SELECTION_CHANGED));
      return { ok: true, id, applied: [] };
    });
    await choose(select, "cpu");
    expect(select.disabled).toBe(true);
    expect(onApplied).not.toHaveBeenCalled();
    await act(async () => { finish(); });
    expect(select.disabled).toBe(false);
    expect(select.value).toBe("cpu");
    expect(select.previousElementSibling!.textContent).toContain("Процессор");
    expect(onApplied).toHaveBeenCalledTimes(1);
    await choose(select, "custom");
    await act(async () => {
      window.dispatchEvent(new Event(SETTINGS_CHANGED));
      window.dispatchEvent(new Event("resize"));
      setUiScale(150);
    });
    expect(select.value).toBe("custom");
    expect(select.previousElementSibling!.textContent).toContain(subtitle);
    expect(vi.mocked(api.applyPreset).mock.calls).toEqual([["cpu"], ["custom"]]);
    expect(onApplied).toHaveBeenCalledTimes(2);
  });

  it("unlocks after rejection", async () => {
    data = { ...data, current: "cpu" };
    let reject!: (error: Error) => void;
    vi.mocked(api.applyPreset).mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }));
    const onApplied = vi.fn();
    const { container } = await mount(<PresetsSection onApplied={onApplied} />);
    const select = field(container);
    await choose(select, "gpu");
    expect(select.disabled).toBe(true);
    await act(async () => { reject(new Error("refused")); });
    expect(onApplied).not.toHaveBeenCalled();
    expect(select.disabled).toBe(false);
    expect(container.querySelector('[role="alert"]')!.textContent).toContain("refused");
    expect(select.value).toBe("gpu");
    expect(select.previousElementSibling!.textContent).toContain(presets[1].subtitle);
    await choose(select, "custom");
    expect(select.value).toBe("custom");
    expect(vi.mocked(api.applyPreset).mock.calls).toEqual([["gpu"], ["custom"]]);
    expect(onApplied).toHaveBeenCalledTimes(1);
  });
});
