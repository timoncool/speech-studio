// @vitest-environment happy-dom
import { act, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, test, vi } from "vitest";
import ProjectSettings from "../src/components/speech/ProjectSettings";
import RuAccentV2 from "../src/components/setup/RuAccentV2";
import type { SpeechProject } from "../src/lib/speech";
import { openSettings } from "../src/lib/settingsNav";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key } }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
vi.mock("../src/lib/engines", () => ({
  CLOUD_ENGINES: [],
  useEngines: () => [false, true].map(stress => ({
    id: String(stress), name: String(stress), reads: { stress, yo: true }, languages: [], presets: [], clone: "none",
  })),
}));
vi.mock("../src/lib/voices", () => ({ useVoices: () => ({ listing: null }) }));
vi.mock("../src/lib/settingsNav", () => ({ openSettings: vi.fn() }));
vi.mock("../src/components/Hint", () => ({ default: () => null }));

vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
const host = document.createElement("div");
document.body.append(host);
let root = createRoot(host);
const render = (node: ReactNode) => act(() => root.render(node));
afterEach(() => {
  act(() => root.unmount());
  root = createRoot(host);
  vi.clearAllMocks();
});

test("project uses reads.stress, retains preference and links both engines to shared models", () => {
  const onChange = vi.fn();
  for (const stress of [false, true]) {
    const project = { chapters: [], settings: {
      engine: String(stress), lang: "auto", auto_stress: true, params: { seed_mode: "random" }, qc: {},
    } } as unknown as SpeechProject;
    render(<ProjectSettings project={project} onChange={onChange} onClose={vi.fn()} />);
    const label = Array.from(host.querySelectorAll("label")).find(el => el.textContent.includes("speech.autoStress"))!;
    const checkbox = label.querySelector("input")!;
    expect(checkbox.disabled).toBe(!stress);
    expect(checkbox.checked).toBe(stress);
    expect(host.textContent.includes("ru2a.unsupported")).toBe(!stress);
    expect(project.settings.auto_stress).toBe(true);
    Array.from(host.querySelectorAll("button")).find(el => el.textContent === "ru2.title")!.click();
    expect(openSettings).toHaveBeenCalledWith("models:ruaccent2");
  }
  expect(openSettings).toHaveBeenCalledTimes(2);
  expect(onChange).not.toHaveBeenCalled();
});

const components = ["small", "medium", "large", "stress-small", "stress-big", "patch"]
  .map(part => ({ id: "ruaccent2-" + part, installed: part === "patch", size: 100 }));

test("requests only missing package members for confirmation without activating a model", () => {
  const download = vi.fn();
  render(<RuAccentV2 components={components} disabled={false} reload={vi.fn()}
    download={download} canDownload={() => true} />);
  expect(download).not.toHaveBeenCalled();
  const buttons = host.querySelectorAll("button");
  for (const button of buttons) button.click();
  expect(download.mock.calls.map(call => call[1])).toEqual([
    ["ruaccent2-small", "ruaccent2-stress-small"],
    ["ruaccent2-medium", "ruaccent2-stress-small"],
    ["ruaccent2-large", "ruaccent2-stress-big"],
  ]);
  expect(host.querySelector("select")!.value).toBe("v1");
});

test("blocks packages with queued or absent members", () => {
  const download = vi.fn();
  render(<RuAccentV2 components={components.filter(c => c.id !== "ruaccent2-large")}
    disabled={false} reload={vi.fn()} download={download} canDownload={id => id !== "ruaccent2-stress-small"} />);
  expect(host.querySelectorAll("button:disabled")).toHaveLength(3);
  expect(download).not.toHaveBeenCalled();
});
