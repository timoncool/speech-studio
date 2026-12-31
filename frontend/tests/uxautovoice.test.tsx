// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, unmountAll } from "./support/mounted";
import { api, SELECTION_CHANGED, type HardwarePresets } from "../src/lib/api";
import { autoSpeechChoice } from "../src/lib/autoSpeechChoice";
import { isCloudEngine, refreshEngines } from "../src/lib/engines";
import { speechApi, type EngineCaps } from "../src/lib/speech";
import i18n from "../src/lib/i18n";
import Home from "../src/components/speech/ProjectsHome";
import Quick from "../src/components/speech/QuickSpeak";

vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/lib/speech", () => ({
  speechApi: {
    engines: vi.fn(), list: vi.fn(async () => ({ projects: [] })),
    create: vi.fn(), synth: vi.fn(), export: vi.fn(),
  },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const local = { id: "supertonic", name: "Supertonic", languages: ["en"], needs_voice: false, unavailable: null };
const other = { ...local, id: "voxcpm", name: "Vox", languages: ["ru"] };
const cloud = { ...local, id: "google", name: "Google" };
const mixed = [
  { ...local, id: "higgs", name: "Higgs", unavailable: "Missing weights" },
  cloud,
  { ...local, id: "drama", name: "Drama", needs_voice: true },
  { ...local, id: "qwen3-tts", name: "Qwen", voice_modes: { presets: false, library: true } },
  local, other,
];
let inventory: HardwarePresets;

beforeEach(() => {
  vi.clearAllMocks();
  refreshEngines();
  inventory = {
    current: "custom", presets: [],
    hardware: { gpuName: "", totalVramGb: 0, totalRamGb: 16, hasGpu: false, recommended: "", reason: "" },
  };
  vi.spyOn(api, "hwPresets").mockImplementation(async () => inventory);
  vi.mocked(speechApi.engines).mockResolvedValue({ engines: mixed as EngineCaps[] });
});

afterEach(async () => {
  await unmountAll();
  vi.restoreAllMocks();
});

it("respects a known language and requires an installed voice mode without a recording", () => {
  expect(autoSpeechChoice(mixed, inventory.hardware, isCloudEngine, "ru")).toBe(other.id);
  expect(autoSpeechChoice(mixed, inventory.hardware, isCloudEngine, "fr")).toBe("");
  expect(autoSpeechChoice(mixed, undefined, isCloudEngine)).toBe("");
  expect(autoSpeechChoice(mixed, inventory.hardware, isCloudEngine)).toBe(local.id);
});

for (const Screen of [Home, Quick]) {
  it(`${Screen.name}: follows inventory until a manual choice, then blocks rather than switching`, async () => {
    const { container } = await mount(<Screen onOpen={vi.fn()} onClose={vi.fn()} />);
    const select = container.querySelector("select")!;
    expect(select.value).toBe(local.id);
    const update = (ready_tts: string[]) => act(async () => {
      inventory = { ...inventory, hardware: { ...inventory.hardware, ready_tts } };
      window.dispatchEvent(new Event(SELECTION_CHANGED));
    });
    await update([other.id]);
    expect(select.value).toBe(other.id);
    await update([local.id, other.id]);
    await act(async () => {
      select.value = other.id;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await update([local.id]);
    expect(select.value).toBe(other.id);
    expect(select.selectedOptions[0].disabled).toBe(true);
    await update([local.id, other.id]);
    expect(select.value).toBe(other.id);
    expect(select.selectedOptions[0].disabled).toBe(false);
    expect(speechApi.create).not.toHaveBeenCalled();
  });
}

it.each([["empty", []], ["cloud only", [cloud]], ["reference only", [mixed[2]]]] as const)(
  "Quick: %s leaves a visible disabled prompt and cannot submit text", async (_, rows) => {
    vi.mocked(speechApi.engines).mockResolvedValue({ engines: [...rows] as EngineCaps[] });
    const { container } = await mount(<Quick onOpen={vi.fn()} onClose={vi.fn()} />);
    const select = container.querySelector("select")!;
    expect(select.value).toBe("");
    expect(select.selectedOptions[0].textContent).toBe(i18n.t("uxautovoice.none"));
    expect(select.selectedOptions[0].disabled).toBe(true);
    const area = container.querySelector("textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, "Hello");
      area.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const speak = container.querySelector<HTMLButtonElement>("button:has(svg.lucide-sparkles)")!;
    expect(speak.disabled).toBe(true);
    speak.click();
    expect(speechApi.create).not.toHaveBeenCalled();
    expect(speechApi.synth).not.toHaveBeenCalled();
  },
);

it("Home creates with the ready local engine and no reference, and blocks after removal", async () => {
  const { container } = await mount(<Home onOpen={vi.fn()} />);
  const create = container.querySelector<HTMLButtonElement>(`[role="tabpanel"] button[aria-label="${i18n.t("uxhome.editor")}"]`)!;
  vi.mocked(speechApi.create).mockRejectedValueOnce(new Error("stop after create"));
  await act(async () => create.click());
  expect(speechApi.create).toHaveBeenCalledWith(expect.objectContaining({ engine: local.id, voice: null }));
  vi.mocked(speechApi.engines).mockResolvedValue({ engines: [] });
  await act(async () => refreshEngines());
  expect(create.disabled).toBe(true);
  expect(container.querySelector("select")!.value).toBe("");
});
