import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ExportDialog from "../src/components/speech/ExportDialog";
import { speechApi } from "../src/lib/speech";
import { followJob } from "../src/lib/followJob";
import { block, project, take } from "./support/factories";

vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
vi.mock("../src/lib/i18n", async () => {
  const { createInstance } = await import("i18next");
  const { initReactI18next } = await import("react-i18next");
  const { bundles } = await import("../src/locales/additions");
  const instance = createInstance();
  await instance.use(initReactI18next).init({
    lng: "en", resources: { en: { t: bundles.en } }, defaultNS: "t", interpolation: { escapeValue: false },
  });
  return { default: instance, DUB_LANGS: [] };
});

let root: Root;
let host: HTMLElement;
const flush = vi.fn(async () => {});
const repair = vi.fn();
const done = vi.fn();
const button = (label: string) => [...host.querySelectorAll("button")].find(b => b.textContent === label);
const run = () => button("Make the file");
const render = async (text = "Final paragraph", recording = 1) => {
  const book = project([block("first", "Introduction", [take(1)]), block("last", text, [take(recording)])]);
  await act(async () => root.render(createElement(ExportDialog, {
    pid: "book", project: book, flush, onClose: vi.fn(), onChange: vi.fn(), onVoiceMissing: repair, onDone: done,
  })));
};

beforeEach(() => {
  vi.clearAllMocks();
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  vi.spyOn(speechApi, "exportCheck").mockResolvedValue({ problems: [] });
  vi.spyOn(speechApi, "export").mockResolvedValue({ job_id: "job" });
  vi.mocked(followJob).mockResolvedValue({ file: "done.wav", duration: 3 });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

it.each(["missing", "stale", "modified"] as const)("shows the last %s block found after saving and exports after repair", async state => {
  await render();
  flush.mockImplementationOnce(async () => {
    vi.mocked(speechApi.exportCheck).mockResolvedValueOnce({ problems: [{ block: "last", state }] });
  });
  await act(async () => run()!.click());
  expect(speechApi.export).not.toHaveBeenCalled();
  expect(run()).toBeUndefined();
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("Final paragraph");
  await act(async () => button("Voice the missing")!.click());
  expect(repair).toHaveBeenCalledWith(["last"]);
  await render("Corrected last paragraph", 2);
  await act(async () => run()!.click());
  expect(speechApi.export).toHaveBeenCalledTimes(1);
  expect(done).toHaveBeenCalledWith("done.wav");
});

it("ignores a green launch check returned after the last paragraph changed", async () => {
  await render();
  let finish!: () => void;
  vi.mocked(speechApi.exportCheck)
    .mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve({ problems: [] }); }))
    .mockResolvedValueOnce({ problems: [{ block: "last", state: "stale" }] });
  await act(async () => run()!.click());
  await render("Changed paragraph");
  await act(async () => finish());
  expect(run()).toBeUndefined();
  expect(speechApi.export).not.toHaveBeenCalled();
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("Changed paragraph");
});

it("discards a whole-book launch when a chapter is selected during the save", async () => {
  await render();
  let finish!: () => void;
  flush.mockImplementationOnce(() => new Promise<void>(resolve => { finish = resolve; }));
  await act(async () => run()!.click());
  const chapter = host.querySelector("select")!;
  vi.mocked(speechApi.exportCheck).mockResolvedValueOnce({ problems: [{ block: "last", state: "missing" }] });
  await act(async () => {
    chapter.value = "c";
    chapter.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await act(async () => finish());
  expect(speechApi.exportCheck).toHaveBeenLastCalledWith("book", "c");
  expect(run()).toBeUndefined();
  expect(speechApi.export).not.toHaveBeenCalled();
});

it("saves, rechecks and starts only once for two clicks in the same turn", async () => {
  await render();
  const start = run()!;
  await act(async () => { start.click(); start.click(); });
  expect(flush).toHaveBeenCalledTimes(2);
  expect(speechApi.exportCheck).toHaveBeenCalledTimes(2);
  expect(speechApi.export).toHaveBeenCalledTimes(1);
  expect(done).toHaveBeenCalledTimes(1);
});
