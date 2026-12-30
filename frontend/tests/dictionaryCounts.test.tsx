import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import DictionaryDialog from "../src/components/speech/DictionaryDialog";
import { resetProjectRevisions } from "../src/lib/api";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { newEntry, speechApi, type SpeechProject } from "../src/lib/speech";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("../src/lib/voices", () => ({ errorText: String }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/Hint", () => ({ default: () => null, Tip: ({ children }: { children: unknown }) => children }));

const local = newEntry("local");
const studio = newEntry("studio");
const project = { chapters: [] } as unknown as SpeechProject;
const requests: {
  pid: string;
  resolve: (value: { counts: Record<string, number> }) => void;
  reject: (problem: Error) => void;
}[] = [];
let host: HTMLElement;
let root: Root;
const show = (pid = "A") => act(async () => {
  root.render(<DictionaryDialog pid={pid} project={project} onClose={vi.fn()} onSaved={vi.fn()} />);
});
const tick = (ms = 400) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const count = () => host.querySelector('[title="dict.count"]')!.textContent;
const answer = (index: number, value: number) => act(async () => {
  requests[index].resolve({ counts: { [local.id]: value, [studio.id]: value + 1 } });
});
const notice = (changed: string) => act(async () => {
  window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed, pid: "A", by: "window:other" } }));
});

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  resetProjectRevisions();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  requests.length = 0;
  vi.spyOn(speechApi, "dictionaryCounts").mockImplementation(pid =>
    new Promise((resolve, reject) => requests.push({ pid, resolve, reject })));
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    if (new URL(url, location.href).pathname === "/dictionary")
      return Response.json({ entries: [studio] }, { headers: { "x-dictionary-rev": "a".repeat(64) } });
    const put = init.method === "PUT";
    return Response.json(put ? JSON.parse(String(init.body)) : { entries: [local] },
      { headers: { "x-project-rev": put ? "2" : "1" } });
  });
});
afterEach(async () => {
  await act(async () => { root.unmount(); });
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("shares one result across tabs and hides it until a draft has been saved and recounted", async () => {
  await show();
  await tick();
  await answer(0, 4);
  expect(count()).toBe("4");
  const tabs = host.querySelectorAll<HTMLButtonElement>('[role="tab"]');
  await act(async () => { tabs[1].click(); });
  expect(count()).toBe("5");
  await tick();
  await act(async () => { tabs[0].click(); });
  await act(async () => { host.querySelector<HTMLInputElement>('li input[type="checkbox"]')!.click(); });
  expect(count()).toBe("");
  await tick(600);
  expect(requests).toHaveLength(1);
  expect(count()).toBe("");
  await tick();
  await answer(1, 0);
  expect(count()).toBe("0");
});

it("ignores late results and failures across external reloads and retries a current failure", async () => {
  await show();
  await tick();
  await notice("dictionary");
  await tick();
  await notice("project");
  await tick();
  await answer(2, 8);
  await answer(0, 2);
  await act(async () => { requests[1].reject(Error("old")); });
  expect(count()).toBe("8");
  expect(host.querySelector('[role="alert"]')).toBeNull();
  await notice("everything");
  expect(count()).toBe("");
  await tick();
  await act(async () => { requests[3].reject(Error("offline")); });
  expect(count()).toBe("");
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("offline");
  await act(async () => { host.querySelector<HTMLButtonElement>('[role="alert"] button')!.click(); });
  await tick();
  await answer(4, 9);
  expect(count()).toBe("9");
  expect(host.querySelector('[role="alert"]')).toBeNull();
});

it("isolates matching rule IDs after switching projects and reopening the dialog", async () => {
  await show();
  await tick();
  await show("B");
  await tick();
  await answer(1, 6);
  await answer(0, 3);
  expect(count()).toBe("6");
  await act(async () => { root.render(null); });
  await show("B");
  expect(count()).toBe("");
  await tick();
  await act(async () => { root.render(null); });
  await show("B");
  await tick();
  expect(requests.map(request => request.pid)).toEqual(["A", "B", "B", "B"]);
  await answer(3, 7);
  await answer(2, 1);
  expect(count()).toBe("7");
});
