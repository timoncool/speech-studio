import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import DictionaryDialog from "../src/components/speech/DictionaryDialog";
import { resetProjectRevisions } from "../src/lib/api";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { newEntry, type DictEntry, type SpeechProject } from "../src/lib/speech";
import { mount, unmountAll } from "./support/mounted";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("../src/lib/voices", () => ({ errorText: String }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/Hint", () => ({ default: () => null, Tip: ({ children }: { children: unknown }) => children }));

const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(1200); });
const snapshot = (entries: DictEntry[], rev: number) =>
  Response.json({ entries }, { headers: { "x-project-rev": String(rev) } });
const put = vi.fn<(entries: DictEntry[], revision: string | null) => Promise<Response>>();
const close = vi.fn();
let host: HTMLElement;
const press = (key: string) => act(async () => {
  const button = Array.from(host.querySelectorAll("button")).find(b =>
    b.textContent === key || b.getAttribute("aria-label") === key);
  if (!button) throw Error(key);
  button.click();
});
const input = (key: string) => host.querySelector<HTMLInputElement>(`[aria-label="dict.${key}"]`)!;
const edit = (key: string, value: string) => act(async () => {
  const field = input(key);
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
  field.dispatchEvent(new Event("input", { bubbles: true }));
});

let server: DictEntry[];
let revision: number;
beforeEach(async () => {
  vi.useFakeTimers();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  resetProjectRevisions();
  close.mockClear();
  revision = 7;
  server = [newEntry("existing")];
  put.mockReset().mockImplementation(async entries => snapshot(entries, ++revision));
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const path = new URL(url, location.href).pathname;
    if (path.endsWith("dictionary-counts")) return Response.json({ counts: {} });
    if (init.method === "PUT")
      return put(JSON.parse(String(init.body)).entries, new Headers(init.headers).get("x-project-rev"));
    if (path === "/dictionary")
      return Response.json({ entries: [] }, { headers: { "x-dictionary-rev": "a".repeat(64) } });
    return snapshot(server, revision);
  });
  const project = { chapters: [] } as unknown as SpeechProject;
  host = (await mount(<DictionaryDialog pid="A" project={project} onSaved={vi.fn()} onClose={close} />)).container;
});
afterEach(async () => {
  await unmountAll();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("keeps an unfinished rule local through debounce and close, then saves the full list", async () => {
  await tick();
  expect(put).not.toHaveBeenCalled();
  await press("dict.add");
  await tick();
  expect(put).not.toHaveBeenCalled();
  expect(host.querySelector('[role="alertdialog"]')).toBeNull();
  await edit("say", "spoken");
  await edit("find", "   ");
  await tick();
  await press("a11y.close");
  expect(close).not.toHaveBeenCalled();
  expect(put).not.toHaveBeenCalled();
  expect(input("say").value).toBe("spoken");
  expect(input("find").getAttribute("aria-invalid")).toBe("true");
  await edit("find", "written");
  await tick();
  expect(put).toHaveBeenCalledExactlyOnceWith([expect.objectContaining({ find: "written", say: "spoken" }), ...server], "7");
  await press("a11y.close");
  expect(close).toHaveBeenCalledOnce();
});

it("shows dict-invalid inline and retries the corrected draft against the unchanged revision", async () => {
  put.mockResolvedValueOnce(Response.json({ error: "dict-invalid", detail: "pattern" }, { status: 400 }));
  await edit("find", "[");
  await tick();
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("dict-invalid");
  expect(host.querySelector('[role="alertdialog"]')).toBeNull();
  expect(input("find").value).toBe("[");
  await press("a11y.close");
  expect(close).not.toHaveBeenCalled();
  expect(put).toHaveBeenCalledOnce();
  await edit("find", "corrected");
  await tick();
  expect(put).toHaveBeenLastCalledWith([{ ...server[0], find: "corrected" }], "7");
  expect(host.querySelector('[role="alert"]')).toBeNull();
});

it("advances the base on a late success without replacing or sending newer unfinished input", async () => {
  let finish!: () => void;
  put.mockImplementationOnce(entries => new Promise(resolve => {
    finish = () => resolve(snapshot(entries, ++revision));
  }));
  await edit("say", "first");
  await tick();
  await edit("find", "");
  await edit("say", "last");
  await act(async () => finish());
  await tick();
  expect(put).toHaveBeenCalledOnce();
  expect(input("find").value).toBe("");
  expect(input("say").value).toBe("last");
  await edit("find", "done");
  await tick();
  expect(put).toHaveBeenLastCalledWith([{ ...server[0], find: "done", say: "last" }], "8");
});

it("requires an explicit choice on a foreign revision and still waits for completion", async () => {
  const original = server[0];
  await edit("find", "");
  await edit("say", "mine");
  server = [newEntry("other")];
  revision++;
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "A", by: "window:other" } }));
  });
  await tick();
  expect(host.querySelector('[role="alertdialog"]')).not.toBeNull();
  await press("speech.conflictLocal");
  await press("speech.conflictLocal");
  await tick();
  expect(host.querySelector('[role="alertdialog"]')).toBeNull();
  expect(put).not.toHaveBeenCalled();
  expect(input("say").value).toBe("mine");
  await edit("find", "done");
  await tick();
  expect(put).toHaveBeenCalledExactlyOnceWith([{ ...original, find: "done", say: "mine" }], "8");
});
