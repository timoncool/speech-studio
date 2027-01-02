// @vitest-environment happy-dom
import { act, type ReactNode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectsHome from "../src/components/speech/ProjectsHome";
import { speechApi } from "../src/lib/speech";
import { api } from "../src/lib/api";
import { askDirector } from "../src/lib/cloudConsent";
import { openSettings } from "../src/lib/settingsNav";
import { mount } from "./support/mounted";

vi.mock("react-i18next", () => ({ useTranslation: () => ({
  t: (key: string, data?: { reason?: string }) => data?.reason || key, i18n: { language: "en" },
}) }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [], isCloudEngine: () => false }));
vi.mock("../src/lib/api", () => ({
  api: { setupStatus: vi.fn() }, ApiError: class extends Error {},
  useSpeechChoice: () => ({ engine: "local", blocked: false, data: {} }),
}));
vi.mock("../src/lib/settingsNav", () => ({ openSettings: vi.fn() }));
vi.mock("../src/lib/cloudConsent", () => ({ askDirector: vi.fn(), CLOUD_ENGINE_NAMES: {} }));
vi.mock("../src/lib/useRecentProjects", () => ({ useRecentProjects: () => ({ projects: [], loadError: null }) }));
vi.mock("../src/components/FieldDictation", () => ({ default: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({
  default: ({ onChange }: { onChange: (value: string) => void }) => <button onClick={() => onChange("shared")}>voice</button>,
}));
vi.mock("../src/components/speech/QuickSpeak", () => ({
  default: ({ active, children }: { active: boolean; children: ReactNode }) => active ? children : null,
  SpeechEngineSelect: () => null,
}));
vi.mock("../src/components/speech/BookImport", () => ({ default: () => null, FileBlockField: () => null }));
vi.mock("../src/components/speech/RenderLibrary", () => ({ default: () => null }));

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", vi.fn());
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

async function click(label: string) {
  const button = [...document.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === label || b.textContent?.startsWith(label));
  await act(async () => button!.click());
}

function enter(label: string, value: string) {
  const input = document.querySelector<HTMLInputElement | HTMLTextAreaElement>(`[aria-label="${label}"]`)!;
  act(() => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

it("preserves both roles in the shared text field and opens the dialogue without a shared voice", async () => {
  const create = vi.spyOn(speechApi, "create").mockResolvedValue({ project_id: "dialogue" } as Awaited<ReturnType<typeof speechApi.create>>);
  const open = vi.fn();
  await mount(<ProjectsHome onOpen={open} />);
  const text = "A: Hello\nB: Hi";
  enter("speech.text", text);
  await click("voice");
  await click("speech.way_subs");
  await click("speech.way_podcast");
  await click("uxsources.dialogue");
  expect(document.activeElement).toBe(document.querySelector("textarea"));
  expect(document.querySelector("textarea")!.value).toBe(text);
  expect(document.body.textContent).toContain("uxsources.roles");
  expect(create).not.toHaveBeenCalled();
  await click("uxhome.editor");
  expect(create).toHaveBeenCalledWith(expect.objectContaining({ text, split: "lines", voice: null }));
  expect(open).toHaveBeenCalledWith("dialogue");
});

it("keeps named participants across closing and switching sources; only Write asks for consent", async () => {
  const podcast = vi.spyOn(speechApi, "podcast").mockRejectedValue(new Error("offline"));
  vi.mocked(askDirector).mockResolvedValueOnce(false).mockResolvedValueOnce(true);
  await mount(<ProjectsHome onOpen={vi.fn()} />);
  await click("speech.way_podcast");
  await click("uxsources.topic");
  enter("podcast.topic", "Topic");
  enter("podcast.speakerName", "Host A");
  await act(async () => document.querySelector<HTMLButtonElement>('[aria-label="a11y.close"]')!.click());
  await click("speech.way_text");
  await click("speech.way_podcast");
  await click("uxsources.topic");
  expect(document.querySelector<HTMLInputElement>('[aria-label="podcast.speakerName"]')!.value).toBe("Host A");
  expect(askDirector).not.toHaveBeenCalled();
  expect(fetch).not.toHaveBeenCalled();
  await click("podcast.write");
  expect(askDirector).toHaveBeenCalledTimes(1);
  expect(podcast).not.toHaveBeenCalled();
  await click("podcast.write");
  expect(podcast).toHaveBeenCalledTimes(1);
  expect(podcast.mock.calls[0][0].speakers.map(s => s.name)).toEqual(["Host A", "podcast.guest"]);
});

it("keeps subtitle errors beside the file and retries through the timed import", async () => {
  const importSubs = vi.spyOn(speechApi, "fromSubtitles").mockRejectedValueOnce(new Error("bad cue"))
    .mockResolvedValueOnce({ project_id: "timed" } as Awaited<ReturnType<typeof speechApi.fromSubtitles>>);
  const open = vi.fn();
  const { container } = await mount(<ProjectsHome onOpen={open} />);
  await click("speech.way_subs");
  const input = container.querySelector<HTMLInputElement>('input[accept*=".srt"]')!;
  const choose = async (file: File) => {
    Object.defineProperty(input, "files", { configurable: true, value: [file] });
    await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  };
  const alert = () => container.querySelector('[role="tabpanel"] [role="alert"]');
  await choose(new File(["bad"], "wrong.txt"));
  expect(alert()?.textContent).toContain("wrong.txt");
  expect(importSubs).not.toHaveBeenCalled();
  await choose(new File(["bad"], "broken.srt"));
  expect(alert()?.textContent).toContain("broken.srt");
  expect(alert()?.textContent).toContain("bad cue");
  expect(open).not.toHaveBeenCalled();
  const file = new File(["WEBVTT\n\n00:01.000 --> 00:02.000\nHi"], "good.vtt");
  await choose(file);
  expect(importSubs).toHaveBeenLastCalledWith(file, undefined);
  expect(alert()).toBeNull();
  expect(open).toHaveBeenCalledWith("timed");
});

it("groups exercises outside package import and links missing Drama to installation", async () => {
  vi.mocked(api.setupStatus).mockResolvedValue({ components: [] } as unknown as Awaited<ReturnType<typeof api.setupStatus>>);
  const { container } = await mount(<ProjectsHome onOpen={vi.fn()} />);
  await click("speech.way_more");
  const picker = container.querySelector<HTMLSelectElement>("#speech-way-panel select")!;
  const group = picker.closest("fieldset")!;
  expect(group.textContent).toContain("uxsources.practice");
  expect(group.textContent).not.toContain("speech.openPack");
  await act(async () => {
    picker.value = "ru_drama_ipa";
    picker.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(group.querySelector('[role="status"]')?.textContent).toContain("uxsources.runtime");
  await click("uxsources.install");
  expect(openSettings).toHaveBeenCalledWith("models:drama3");
});

it("keeps text and keyboard focus through the whole source strip",async()=>{
  const {container}=await mount(<ProjectsHome onOpen={vi.fn()} />);
  enter("speech.text","Draft");
  const tabs=Array.from(container.querySelectorAll<HTMLButtonElement>('[role=tab][data-source]'));
  expect(tabs).toHaveLength(6);
  tabs[0].focus();
  for(const tab of [...tabs.slice(1),tabs[0]]) {
    await act(async()=>{ document.activeElement!.dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowRight",bubbles:true})); });
    expect(document.activeElement).toBe(tab);
    expect(tab.getAttribute("aria-selected")).toBe("true");
    expect(tabs.filter(t=>t.tabIndex===0)).toEqual([tab]);
  }
  expect(container.querySelector("textarea")!.value).toBe("Draft");
});
