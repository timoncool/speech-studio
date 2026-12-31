import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ExportDialog from "../src/components/speech/ExportDialog";
import ProjectsHome from "../src/components/speech/ProjectsHome";
import { getCoded, resetProjectRevisions, WINDOW_ID } from "../src/lib/api";
import type { SpeechProject } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, params?: { n?: string }) => params?.n === undefined ? key : key + ":" + params.n,
    i18n: { language: "en", t: (key: string) => key },
  }),
}));

afterEach(() => { resetProjectRevisions(); vi.unstubAllGlobals(); });

async function readBook() {
  vi.stubGlobal("fetch", async () => Response.json({ kind: "speech", chapters: [], settings: { loudness: "off" } },
    { headers: { "x-project-rev": "3" } }));
  return getCoded<SpeechProject>("/projects/book");
}

it("keeps portable audio independent of editor access and drops late responses after a project switch", async () => {
  let finish!: (value: Response) => void;
  const pending = new Promise<Response>(resolve => { finish = resolve; });
  const http = vi.fn<(url: string, init: RequestInit) => Promise<Response>>(() => pending);
  const project = await readBook();
  vi.stubGlobal("fetch", http);
  const dialog = (pid: string) => createElement(ExportDialog, {
    pid, project, flush: async () => undefined, onClose: vi.fn(), onVoiceMissing: vi.fn(), onDone: vi.fn(), onChange: vi.fn(),
  });
  const { container, rerender } = await mount(dialog("book"));
  const pack = () => [...container.querySelectorAll("button")].find(button => button.textContent === "speech.packRun")!;
  const audio = container.querySelector<HTMLInputElement>('input[name="publicAudio"]')!;
  expect(audio.checked).toBe(false);
  await act(async () => audio.click());
  await act(async () => { pack().click(); });
  expect(http).toHaveBeenCalledTimes(1);
  const [url, request] = http.mock.calls[0];
  expect(url).toMatch(/\/projects\/book\/package$/);
  expect(request.method).toBe("POST");
  expect(JSON.parse(String(request.body))).toEqual({ audio: true });
  const headers = new Headers(request.headers);
  expect(headers.get("x-speech-window")).toBe(WINDOW_ID);
  expect(headers.has("x-acting-editor")).toBe(false);
  expect(headers.has("x-acting-nonce")).toBe(false);
  expect(pack().disabled).toBe(true);
  await rerender(dialog("next"));
  expect(pack().disabled).toBe(false);
  await act(async () => { finish(Response.json({ file: "old.speechproj", bytes: 20 })); });
  expect(pack().disabled).toBe(false);
  expect(http).toHaveBeenCalledTimes(1);
  expect(container.textContent).not.toContain("old.speechproj");
});

it("continues portable packaging when flush installs the saved snapshot for the same project", async () => {
  const project = await readBook();
  const http = vi.fn(async () => Response.json({ file: "book.speechproj", bytes: 20 }));
  vi.stubGlobal("fetch", http);
  let finish!: () => void;
  const saved = new Promise<void>(resolve => { finish = resolve; });
  const dialog = (snapshot: SpeechProject) => createElement(ExportDialog, {
    pid: "book", project: snapshot, flush: () => saved, onClose: vi.fn(), onVoiceMissing: vi.fn(),
    onDone: vi.fn(), onChange: vi.fn(),
  });
  const { container, rerender } = await mount(dialog(project));
  const pack = () => [...container.querySelectorAll("button")].find(button => button.textContent === "speech.packRun");
  await act(async () => { pack()!.click(); });
  await rerender(dialog({ ...project }));
  expect(pack()!.disabled).toBe(true);
  expect(http).not.toHaveBeenCalled();
  await act(async () => finish());
  expect(http).toHaveBeenCalledWith(expect.stringMatching(/\/projects\/book\/package$/),
    expect.objectContaining({ method: "POST", body: JSON.stringify({ audio: false }) }));
  expect(pack()).toBeUndefined();
});

it("reports an import into an empty library before opening the new project, without editor credentials", async () => {
  const sent: RequestInit[] = [];
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url, window.location.href).pathname;
    if (path === "/projects") return Response.json({ projects: [] });
    if (path === "/engines") return Response.json({ engines: [] });
    if (path === "/engine/presets") return Response.json({ hardware: {}, presets: [] });
    if (path === "/speechproj/import") {
      sent.push(init);
      return Response.json({ project_id: "newbook", voices_added: [] });
    }
    throw new Error(path);
  });
  const onOpen = vi.fn();
  const { container } = await mount(createElement(ProjectsHome, { onOpen }));
  const input = container.querySelector<HTMLInputElement>('input[accept=".speechproj"]')!;
  const file = new File(["synthetic"], "personal-test.speechproj");
  Object.defineProperty(input, "files", { value: [file] });
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(sent).toHaveLength(1);
  expect(sent[0].method).toBe("POST");
  expect([...(sent[0].body as FormData).keys()]).toEqual(["file"]);
  expect(new Headers(sent[0].headers).has("x-acting-nonce")).toBe(false);
  expect(container.textContent).toContain("fk017.imported:0");
  expect(container.textContent).toContain("personalCopy.imported");
  expect(onOpen).not.toHaveBeenCalled();
  await act(async () => { [...container.querySelectorAll("button")].find(button => button.textContent === "fk017.open")!.click(); });
  expect(onOpen).toHaveBeenCalledWith("newbook");
});
