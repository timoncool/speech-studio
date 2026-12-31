// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import ProjectsHome from "../src/components/speech/ProjectsHome";
import { api, ApiError } from "../src/lib/api";
import { speechApi } from "../src/lib/speech";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("../src/lib/engines", async original => ({
  ...await original<typeof import("../src/lib/engines")>(),
  useEngines: () => [{ id: "higgs", name: "Higgs" }],
}));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/lib/api", async original => ({
  ...await original<typeof import("../src/lib/api")>(),
  useSpeechChoice: () => ({ engine: "higgs", blocked: false, data: {}, supported: () => true }),
}));

beforeEach(() => {
  localStorage.setItem("speech.start.way", "files");
  vi.spyOn(speechApi, "list").mockResolvedValue({ projects: [] });
  vi.spyOn(speechApi, "create").mockImplementation(async body => ({
    project_id: String(body.name), project: {} as Awaited<ReturnType<typeof speechApi.create>>["project"],
  }));
  vi.spyOn(speechApi, "synth").mockImplementation(async pid => ({ job_id: pid }));
  vi.spyOn(api, "watchJob").mockImplementation(async job => job === "export" ? { file: "render.mp3" } : { failed: [] });
  vi.spyOn(speechApi, "exportCheck").mockResolvedValue({ problems: [] });
  vi.spyOn(speechApi, "export").mockResolvedValue({ job_id: "export" });
  vi.spyOn(speechApi, "exportsToFolder").mockResolvedValue({ folder: "chosen", copied: 1 });
});

afterEach(() => {
  localStorage.removeItem("speech.start.way");
  vi.restoreAllMocks();
});

async function home() {
  const { container } = await mount(<ProjectsHome onOpen={vi.fn()} />);
  const button = (key: string) => [...container.querySelectorAll("button")].find(b => b.textContent?.startsWith(key))!;
  const click = async (key: string) => act(async () => { button(key).click(); });
  const select = async (...names: string[]) => {
    const input = container.querySelector<HTMLInputElement>('input[accept=".txt,.md"]')!;
    Object.defineProperty(input, "files", { value: names.map(name => new File(["test"], name)) });
    await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  };
  return { container, button, click, select };
}

it("opens the correct picker for each project layout only in Files", async () => {
  const { container, click, button } = await home();
  for (const [key, accept] of [["uxbatch.chapters", ".txt"], ["uxbatch.separate", ".txt,.md"]]) {
    const picker = container.querySelector<HTMLInputElement>(`input[accept="${accept}"]`)!;
    const open = vi.spyOn(picker, "click").mockImplementation(() => {});
    await click(key);
    expect(picker.multiple).toBe(true);
    expect(open).toHaveBeenCalledTimes(1);
  }
  await click("speech.way_text");
  expect(button("uxbatch.chapters")).toBeUndefined();
  expect(button("uxbatch.separate")).toBeUndefined();
});

it("groups identical engine failures with a model link but keeps local failures and exports in order", async () => {
  const { container, select, click, button } = await home();
  vi.mocked(speechApi.synth)
    .mockRejectedValueOnce(new ApiError("model_missing", "missing weights"))
    .mockResolvedValueOnce({ job_id: "ready" })
    .mockRejectedValueOnce(new ApiError("model_missing", "missing weights"))
    .mockRejectedValueOnce(new Error("local problem"));
  const files = ["first.txt", "ready.md", "third.txt", "last.txt"];
  await select(...files);
  expect(container.textContent?.match(/missing weights/g)).toHaveLength(1);
  expect(container.querySelectorAll("li [role=alert]")).toHaveLength(1);
  expect(container.querySelector("li [role=alert]")?.textContent).toBe("local problem");
  const settings = vi.fn();
  window.addEventListener(OPEN_SETTINGS_EVENT, settings, { once: true });
  await click("speech.openModels");
  expect(settings.mock.calls[0][0].detail).toBe("models:higgs");
  expect(button("batch.saveAll").disabled).toBe(false);
  await click("batch.saveAll");
  expect(speechApi.exportsToFolder).toHaveBeenCalledExactlyOnceWith("ready", ["render.mp3"], undefined);
  expect(button("batch.saveAll").disabled).toBe(true);
  await click("uxbatch.retry");
  expect(speechApi.create).toHaveBeenCalledTimes(4);
  expect(vi.mocked(speechApi.synth).mock.calls.map(([pid]) => pid)).toEqual(["first", "ready", "third", "last", "first", "third", "last"]);
  expect([...container.querySelectorAll("li [title]")].map(el => el.getAttribute("title"))).toEqual(files);
  expect(container.querySelector("[role=alert]")).toBeNull();
  await click("batch.saveAll");
  expect(vi.mocked(speechApi.exportsToFolder).mock.calls.slice(1)).toEqual(
    ["first", "third", "last"].map(pid => [pid, ["render.mp3"], "chosen"]));
});

it("stops after the current file and resumes only the pending file", async () => {
  const { select, click, button } = await home();
  let finish!: () => void;
  vi.mocked(api.watchJob).mockReturnValueOnce(new Promise(resolve => { finish = () => resolve({ failed: [] }); }));
  await select("first.txt", "second.md");
  await click("uxbatch.stop");
  await act(async () => { finish(); });
  expect(speechApi.create).toHaveBeenCalledTimes(1);
  expect(button("batch.saveAll").disabled).toBe(false);
  await click("uxbatch.retry");
  expect(vi.mocked(speechApi.synth).mock.calls.map(([pid]) => pid)).toEqual(["first", "second"]);
});
