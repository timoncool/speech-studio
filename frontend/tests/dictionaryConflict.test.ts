import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { resetProjectRevisions } from "../src/lib/api";
import { newEntry, type DictEntry, type SpeechProject } from "../src/lib/speech";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";

let language = "en";
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => language + key }) }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("../src/lib/voices", () => ({ errorText: String }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/Hint", () => ({ default: () => null, Tip: ({ children }: { children: unknown }) => children }));

type Props = { pid: string; project: SpeechProject; onClose: () => void; onSaved: () => void };
const { default: Dialog } = await vi.importActual<{ default: ComponentType<Props> }>("../src/components/speech/DictionaryDialog");
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let host: HTMLElement;
const onClose = vi.fn(), onSaved = vi.fn();
const show = (pid = "A") => act(async () => {
  root.render(createElement(Dialog, { pid, project: { chapters: [] } as unknown as SpeechProject, onClose, onSaved }));
});
const press = (key: string) => act(async () => {
  const buttons = Array.from(host.querySelectorAll("button"));
  const button = buttons.findLast(b => b.textContent?.startsWith(language + key) || b.getAttribute("aria-label") === language + key);
  if (!button) throw new Error(key);
  button.click();
});
const escape = () => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
const type = (key: string, value: string) => act(async () => {
  const input = host.querySelector<HTMLInputElement>(`[aria-label="${language}dict.${key}"]`)!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
});
const upload = () => act(async () => {
  const input = host.querySelector<HTMLInputElement>('[type="file"]')!;
  Object.defineProperty(input, "files", { configurable: true, value: [new File(["a"], "a.dic")] });
  input.dispatchEvent(new Event("change", { bubbles: true }));
});
function pending() {
  let resolve!: (response: Response) => void;
  const promise = new Promise<Response>(done => { resolve = done; });
  return { promise, resolve };
}
let project: DictEntry[], global: DictEntry[];
let rev: number, token: number;
const writes: unknown[] = [];
const intercept = vi.fn<(path: string, put: boolean) => Promise<Response> | undefined>();
const hash = (n: number) => String(n).padStart(64, "0");
const fail = (error: string, status = 409) => Response.json({ error }, { status });
beforeEach(() => {
  vi.useFakeTimers();
  resetProjectRevisions();
  language = "en";
  onClose.mockClear();
  onSaved.mockClear();
  intercept.mockReset();
  writes.length = 0;
  rev = token = 1;
  project = [newEntry("project")];
  global = [newEntry("global")];
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const path = new URL(url, location.href).pathname;
    if (path.endsWith("dictionary-counts")) return Response.json({ counts: {} });
    const local = path !== "/dictionary";
    const header = local ? "x-project-rev" : "x-dictionary-rev";
    const put = init.method === "PUT";
    if (put) writes.push([path, new Headers(init.headers).get(header), JSON.parse(String(init.body))]);
    const reply = intercept(path, put);
    if (reply) return reply;
    if (put) {
      const { entries } = JSON.parse(String(init.body));
      if (local) { project = entries; rev++; }
      else { global = entries; token++; }
    }
    return Response.json({ entries: local ? project : global }, { headers: { [header]: local ? String(rev) : hash(token) } });
  });
});
afterEach(async () => {
  await act(async () => { root.unmount(); });
  host.remove();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const path = "/projects/A/dictionary";
it("waits for an import across tabs and language changes and flushes both complete lists once", async () => {
  const file = pending();
  intercept.mockImplementation(route => route === "/dictionary/import" ? file.promise : undefined);
  const imported = newEntry("import");
  const local = [{ ...project[0], say: "manual" }, imported];
  const studio = [{ ...global[0], say: "studio" }];
  await show();
  await upload();
  await type("say", "manual");
  await press("dict.global");
  language = "fr";
  await show();
  await type("say", "studio");
  await escape();
  await press("a11y.close");
  expect(onClose).not.toHaveBeenCalled();
  await act(async () => { file.resolve(Response.json({ entries: [imported] })); });
  expect(writes).toEqual([[path, "1", { entries: local }], ["/dictionary", hash(1), { entries: studio }]]);
  expect([rev, token]).toEqual([2, 2]);
  expect(onSaved).toHaveBeenCalledOnce();
  expect(onClose).toHaveBeenCalledOnce();
});

const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(600); });
const notice = (changed = "project") => act(async () => {
  if (changed === "everything") resetProjectRevisions();
  window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed, pid: "A", by: "window:other" } }));
});
const choose = async (key: string) => {
  await press(key);
  await press(key);
};

it("blocks failed reads and saves the filtered 501st rule without truncating the source", async () => {
  project = Array.from({ length: 501 }, (_, i) => newEntry(String(i), i === 500 ? "tail" : ""));
  const expected = project.map((entry, i) => i === 500 ? { ...entry, say: "tail edited" } : entry);
  intercept.mockImplementation(route => route === path ? Promise.resolve(fail("offline", 503)) : undefined);
  await show();
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("offline");
  await press("dict.add");
  await upload();
  await tick();
  expect(writes).toEqual([]);
  expect(intercept.mock.calls.some(([route]) => route === "/dictionary/import")).toBe(false);
  intercept.mockReset();
  await type("search", "tail");
  await press("speech.conflictRetry");
  expect(host.querySelectorAll("ol li")).toHaveLength(1);
  await type("say", "tail edited");
  await tick();
  expect(writes).toEqual([[path, "1", { entries: expected }]]);
  expect(rev).toBe(2);
});

it("keeps drafts through a foreign notice, failed read and consecutive conflicts", async () => {
  await show();
  const draft = [{ ...project[0], say: "mine" }];
  await type("say", "mine");
  project = [newEntry("theirs")];
  rev++;
  intercept.mockImplementation(route => route === path ? Promise.resolve(fail("offline", 503)) : undefined);
  await notice();
  await tick();
  await escape();
  expect(writes).toEqual([]);
  expect(onClose).not.toHaveBeenCalled();
  expect(host.querySelector('[role="alertdialog"]')?.querySelectorAll("button")).toHaveLength(1);
  intercept.mockImplementation((route, put) => {
    if (route !== path || !put || rev >= 4) return;
    rev++;
    return Promise.resolve(fail("project_changed"));
  });
  await press("speech.conflictRetry");
  expect(writes).toEqual([]);
  for (let i = 0; i < 3; i++) await choose("speech.conflictLocal");
  expect(writes).toEqual(["2", "3", "4"].map(base => [path, base, { entries: draft }]));
  expect(rev).toBe(5);
  expect(project).toEqual(draft);
  expect(onSaved).toHaveBeenCalledOnce();
});

it("invalidates a pending confirmation on reconnect and resolves both tabs independently", async () => {
  await show();
  await type("say", "local");
  await press("dict.global");
  await type("say", "studio");
  const expected = [{ ...global[0], say: "studio" }];
  await notice();
  await press("speech.conflictLocal");
  project = [newEntry("remote")];
  rev++;
  token++;
  await notice("everything");
  await tick();
  expect(writes).toEqual([]);
  await choose("speech.conflictServer");
  await choose("speech.conflictLocal");
  await press("dict.project");
  expect(host.querySelector<HTMLInputElement>('[aria-label="endict.find"]')?.value).toBe("remote");
  expect(writes).toEqual([["/dictionary", hash(2), { entries: expected }]]);
  expect([rev, token]).toEqual([2, 3]);
  expect(onSaved).not.toHaveBeenCalled();
});

it("requires a new choice after a global 409 and a lost reply, then accepts the server without PUT", async () => {
  await show();
  await press("dict.global");
  const draft = [{ ...global[0], say: "edited" }];
  intercept.mockImplementation((route, put) => {
    if (!put || route !== "/dictionary") return;
    token++;
    global = [newEntry("server")];
    return token === 2 ? Promise.resolve(fail("dictionary_changed")) : Promise.reject(new Error("lost"));
  });
  await type("say", "edited");
  await escape();
  await choose("speech.conflictLocal");
  await tick();
  expect(onClose).not.toHaveBeenCalled();
  await press("speech.conflictRetry");
  await choose("speech.conflictServer");
  await escape();
  expect(writes).toEqual([1, 2].map(n => ["/dictionary", hash(n), { entries: draft }]));
  expect(token).toBe(3);
  expect(host.querySelector<HTMLInputElement>('[aria-label="endict.find"]')?.value).toBe("server");
  expect(onClose).toHaveBeenCalledOnce();
});

it("does not let a successful studio save hide an in-flight rejection; retries clear and reopens", async () => {
  await show();
  const failure = pending();
  const success = pending();
  intercept.mockImplementation((route, put) => put ? (route === path ? failure.promise : success.promise) : undefined);
  await press("dict.remove");
  await press("dict.global");
  await press("dict.remove");
  await tick();
  await escape();
  await act(async () => { failure.resolve(fail("invalid_request", 400)); });
  await act(async () => {
    global = [];
    success.resolve(Response.json({ entries: global }, { headers: { "x-dictionary-rev": hash(++token) } }));
  });
  expect(onClose).not.toHaveBeenCalled();
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("invalid_request");
  intercept.mockReset();
  await act(async () => { host.firstElementChild!.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
  expect(onClose).toHaveBeenCalledOnce();
  expect(writes).toEqual([[path, "1", { entries: [] }], ["/dictionary", hash(1), { entries: [] }], [path, "1", { entries: [] }]]);
  expect([rev, token]).toEqual([2, 2]);
  await act(async () => { root.render(null); });
  await show();
  expect(host.textContent).toContain("dict.empty");
  await press("dict.global");
  expect(host.textContent).toContain("dict.empty");
});

it("keeps the last edit after an earlier PUT and a failed import during close", async () => {
  const first = pending(), file = pending();
  await show();
  const initial = [{ ...project[0], say: "first" }];
  const final = [{ ...project[0], say: "last" }];
  intercept.mockImplementation((route, put) => route === "/dictionary/import" ? file.promise : put ? first.promise : undefined);
  await type("say", "first");
  await tick();
  await type("say", "last");
  await upload();
  await escape();
  intercept.mockReset();
  await act(async () => {
    file.resolve(fail("bad_file", 400));
    first.resolve(Response.json({ entries: initial }, { headers: { "x-project-rev": String(++rev) } }));
  });
  expect(host.textContent).toContain("bad_file");
  expect(onClose).not.toHaveBeenCalled();
  expect(writes).toEqual([[path, "1", { entries: initial }], [path, "2", { entries: final }]]);
  expect(project).toEqual(final);
  expect(rev).toBe(3);
  await escape();
  expect(onClose).toHaveBeenCalledOnce();
});

it("ignores reads for a previous pid and stale clean reloads", async () => {
  const old = pending(), reload = pending();
  intercept.mockImplementation(route => route === path ? old.promise : undefined);
  await show();
  await show("B");
  intercept.mockImplementation(route => route === "/projects/B/dictionary" ? reload.promise : undefined);
  await notice("everything");
  intercept.mockReset();
  project = [newEntry("new")];
  await notice("everything");
  await act(async () => {
    for (const request of [old, reload]) request.resolve(Response.json({ entries: [] }, { headers: { "x-project-rev": "0" } }));
  });
  expect(host.querySelector<HTMLInputElement>('[aria-label="endict.find"]')?.value).toBe("new");
  expect(writes).toEqual([]);
});
