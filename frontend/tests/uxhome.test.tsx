import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ProjectsHome from "../src/components/speech/ProjectsHome";
import { speechApi } from "../src/lib/speech";
import { followJob } from "../src/lib/followJob";
import { mount } from "./support/mounted";

vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [], isCloudEngine: () => false, subscribeEngines: () => () => {}, refreshEngines: vi.fn() }));
vi.mock("../src/lib/api", () => ({
  api: {}, ApiError: class extends Error {},
  useSpeechChoice: () => ({
    engine: "local", engines: [{ id: "local", name: "Local" }], supported: () => true, data: {}, blocked: false,
  }),
}));
vi.mock("../src/lib/useRecentProjects", () => ({ useRecentProjects: () => ({ projects: [], loadError: null }) }));
vi.mock("../src/components/FieldDictation", () => ({ default: () => null }));
vi.mock("../src/components/ShareMenu", () => ({ default: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({
  default: ({ onChange, value }: { onChange: (voice: string) => void; value: string | null }) =>
    <button onClick={() => onChange("voice")}>{value || "choose"}</button>,
}));

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.removeItem("speech.start.way");
});

async function home() {
  const open = vi.fn();
  vi.spyOn(speechApi, "create").mockResolvedValue({
    project_id: "result", project: { chapters: [{ blocks: [{ id: "first" }] }], status: {} },
  } as never);
  const { container } = await mount(<ProjectsHome onOpen={open} />);
  const button = (key: string) => [...container.querySelectorAll("button")].find(item => item.textContent?.includes(key))!;
  const click = (key: string) => act(async () => button(key).click());
  const edit = (text: string) => act(async () => {
    const field = container.querySelector("textarea")!;
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, text);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  return { container, open, button, click, edit };
}

it("keeps one unnamed draft and its settings when changing sources, then opens it without synthesis", async () => {
  const synth = vi.spyOn(speechApi, "synth");
  const { container, open, button, click, edit } = await home();
  expect(container.querySelectorAll("textarea")).toHaveLength(1);
  expect(button("quick.speak").disabled).toBe(true);
  await edit("First line");
  await click("choose");
  const details = container.querySelector("details")!;
  expect(details.open).toBe(false);
  expect(details.querySelector("summary")!.textContent).toContain("speech.langAuto");
  await act(async () => {
    details.open = true;
    const language = details.querySelector('option[value="ru"]')!.closest("select")!;
    language.value = "ru";
    language.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await click("speech.way_more");
  expect(button("quick.title")).toBeUndefined();
  await click("speech.way_text");
  expect(container.querySelector("textarea")!.value).toBe("First line");
  expect(container.querySelector("summary")!.textContent).toContain("Local");
  expect(container.querySelector("summary")!.textContent).toContain("RU");
  await click("uxhome.editor");
  expect(speechApi.create).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ text: "First line", voice: "voice", lang: "ru", name: undefined }));
  expect(open).toHaveBeenCalledExactlyOnceWith("result");
  expect(synth).not.toHaveBeenCalled();
});

it("keeps the WAV on autoplay refusal and tab return, until the draft changes", async () => {
  const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockRejectedValue(new DOMException("Denied", "NotAllowedError"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "synth" });
  vi.spyOn(speechApi, "exportCheck").mockResolvedValue({ problems: [] });
  vi.spyOn(speechApi, "export").mockResolvedValue({ job_id: "export" });
  vi.spyOn(speechApi, "exportUrl").mockReturnValue("/clip.wav");
  vi.spyOn(speechApi, "saveExportAs").mockResolvedValue({ path: "clip.wav" });
  vi.mocked(followJob).mockResolvedValueOnce({ failed: [] }).mockResolvedValueOnce({ file: "clip.wav" });
  const { container, open, button, click, edit } = await home();
  await edit("Listen");
  await click("quick.speak");
  await vi.waitFor(() => expect(container.textContent).toContain("uxhome.manual"));
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(container.querySelector("audio")!.controls).toBe(true);
  await click("speech.way_files");
  expect(container.querySelector("audio")).toBeNull();
  await click("speech.way_text");
  expect(container.querySelector("audio")!.getAttribute("src")).toBe("/clip.wav");
  expect(play).toHaveBeenCalledTimes(1);
  await click("uxhome.save");
  await click("uxhome.editor");
  expect(speechApi.saveExportAs).toHaveBeenCalledExactlyOnceWith("result", "clip.wav");
  expect(open).toHaveBeenCalledExactlyOnceWith("result");
  expect(speechApi.create).toHaveBeenCalledTimes(1);
  expect(speechApi.synth).toHaveBeenCalledTimes(1);
  expect(speechApi.export).toHaveBeenCalledExactlyOnceWith("result", "wav");
  await edit("Changed");
  expect(container.querySelector("audio")).toBeNull();
  expect(button("uxhome.save")).toBeUndefined();
  expect(container.textContent).not.toContain("uxhome.manual");
  expect(button("quick.speak").disabled).toBe(false);
});
