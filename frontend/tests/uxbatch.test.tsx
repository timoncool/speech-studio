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
vi.mock("../src/components/speech/VoicePicker", () => ({
  default: ({ value, onChange }: { value: string | null; onChange: (voice: string) => void }) =>
    <button onClick={() => onChange("reader")}>{value || "choose"}</button>,
}));
vi.mock("../src/lib/api", async original => ({
  ...await original<typeof import("../src/lib/api")>(),
  useSpeechChoice: () => ({ engine: "higgs", blocked: false, data: {}, supported: () => true }),
}));

beforeEach(() => {
  localStorage.setItem("speech.start.way", "files");
  vi.spyOn(speechApi, "list").mockResolvedValue({ projects: [] });
  vi.spyOn(speechApi, "create").mockImplementation(async body => ({
    project_id: "files" in body ? "book" : String(body.name), project: {} as Awaited<ReturnType<typeof speechApi.create>>["project"],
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
  const onOpen = vi.fn();
  const { container } = await mount(<ProjectsHome onOpen={onOpen} />);
  const button = (key: string) => [...container.querySelectorAll("button")].find(b => b.textContent?.startsWith(key))!;
  const click = async (key: string) => act(async () => { button(key).click(); });
  const chooseFiles = async (accept: string, ...names: string[]) => {
    const input = container.querySelector<HTMLInputElement>(`input[accept="${accept}"]`)!;
    Object.defineProperty(input, "files", { configurable: true, value: names.map(name => new File([name], name)) });
    await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  };
  const select = (...names: string[]) => chooseFiles(".txt,.md", ...names);
  const change = async (value: string) => {
    const field = container.querySelector(`option[value="${value}"]`)!.closest("select")!;
    await act(async () => {
      field.value = value;
      field.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };
  return { container, button, click, select, chooseFiles, onOpen, change };
}

it("opens the correct picker for each project layout only in Files", async () => {
  const { container, click, button, chooseFiles, onOpen } = await home();
  const pickers = [...container.querySelectorAll<HTMLInputElement>('input[accept^=".txt"]')];
  const opens = pickers.map(input => vi.spyOn(input, "click").mockImplementation(() => {}));
  for (const [key, accept, hint] of [["r34import.chapters", ".txt", "r34import.editor"], ["r34import.separate", ".txt,.md", "r34import.queue"]]) {
    const picker = container.querySelector<HTMLInputElement>(`input[accept="${accept}"]`)!;
    const action = button(key);
    action.focus();
    expect(document.activeElement).toBe(action);
    expect(action.getAttribute("aria-label")).toBe(key);
    expect(document.getElementById(action.getAttribute("aria-describedby")!)?.textContent).toContain(hint);
    await click(key);
    expect(picker.multiple).toBe(true);
    expect(picker.click).toHaveBeenCalledTimes(1);
    for (const [index, open] of opens.entries()) {
      expect(open).toHaveBeenCalledTimes(pickers[index] === picker ? 1 : 0);
      open.mockClear();
    }
    await chooseFiles(accept);
    expect(speechApi.create).not.toHaveBeenCalled();
    expect(speechApi.synth).not.toHaveBeenCalled();
    expect(onOpen).not.toHaveBeenCalled();
  }
  await click("speech.way_text");
  expect(button("r34import.chapters")).toBeUndefined();
  expect(button("r34import.separate")).toBeUndefined();
});

it("opens two ordered chapters once, but voices separate projects in the home queue", async () => {
  const { click, change, chooseFiles, select, onOpen, container } = await home();
  await click("speech.way_text");
  await click("choose");
  await change("ru");
  await change("lines");
  await click("speech.way_files");
  await change("blank");
  const settings = { voice: "reader", lang: "ru", split: "blank" };
  await click("r34import.chapters");
  await chooseFiles(".txt", "z.txt", "a.txt");
  expect(speechApi.create).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    ...settings, text: "", files: [{ name: "z.txt", text: "z.txt" }, { name: "a.txt", text: "a.txt" }],
  }));
  expect(onOpen).toHaveBeenCalledExactlyOnceWith("book");
  expect(speechApi.synth).not.toHaveBeenCalled();
  expect(container.textContent).not.toContain("batch.speechTitle");
  await click("r34import.separate");
  await select("z.txt", "a.md");
  expect(speechApi.create).toHaveBeenCalledTimes(3);
  for (const [body] of vi.mocked(speechApi.create).mock.calls.slice(1)) {
    expect(body).toMatchObject(settings);
    expect(body).not.toHaveProperty("files");
  }
  expect(vi.mocked(speechApi.synth).mock.calls.map(([pid]) => pid)).toEqual(["z", "a"]);
  expect(container.textContent).toContain("batch.speechTitle");
  expect(onOpen).toHaveBeenCalledTimes(1);
});

it("preserves a dialogue across Files and More and creates the full last edit immediately", async () => {
  const { container, click, change, button } = await home();
  await click("speech.way_text");
  await change("lines");
  await click("choose");
  const edit = (text: string) => act(() => {
    const area = container.querySelector("textarea")!;
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, text);
    area.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const dialogue = "A: Hello\nB: Hi\n".repeat(2250);
  edit(dialogue);
  for (const way of ["files", "more", "text"]) {
    const tab = button(`speech.way_${way}`);
    tab.focus();
    await click(`speech.way_${way}`);
    expect(tab.getAttribute("aria-selected")).toBe("true");
    if (way === "more") {
      expect(container.querySelector("legend")?.textContent).toContain("r34import.optional");
      expect(button("speech.openPack")).toBeDefined();
      expect(container.querySelector("legend")?.parentElement?.contains(button("speech.openPack"))).toBe(false);
    }
  }
  const area = container.querySelector("textarea")!;
  expect(document.activeElement).toBe(area);
  expect(area.value).toBe(dialogue);
  expect(button("reader")).toBeDefined();
  expect(speechApi.create).not.toHaveBeenCalled();
  const final = dialogue + "A: До встречи!  ";
  edit(final);
  expect(area.value).toBe(final);
  const editor = container.querySelector<HTMLButtonElement>('button[aria-label="uxhome.editor"]')!;
  expect(editor.textContent).toContain("uxhome.editor");
  await act(async () => editor.click());
  expect(speechApi.create).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ text: final, split: "lines", voice: "reader" }));
  expect(speechApi.synth).not.toHaveBeenCalled();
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
