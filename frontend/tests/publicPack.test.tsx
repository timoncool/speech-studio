import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ExportDialog from "../src/components/speech/ExportDialog";
import { getCoded, WINDOW_ID } from "../src/lib/api";
import type { SpeechProject } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en" }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en", t: (key: string) => key } }),
}));
afterEach(() => { vi.unstubAllGlobals(); });

async function screen(empty = false) {
  const http = vi.fn<typeof fetch>();
  vi.stubGlobal("fetch", http);
  const read = (rev: number) => {
    const tracks = empty ? [] : [{ clips: [{ file: "recording.wav" }] }];
    http.mockResolvedValueOnce(Response.json({ kind: "speech", chapters: [], tracks, settings: { loudness: "off" } },
      { headers: { "x-project-rev": String(rev) } }));
    return getCoded<SpeechProject>("/projects/publicbook");
  };
  const project = await read(7);
  let release!: () => void;
  const flush = vi.fn(() => new Promise<void>(resolve => { release = resolve; }));
  const dialog = (pid: string, book = project) => <ExportDialog pid={pid} project={book} flush={flush}
    onChange={vi.fn()} onDone={vi.fn()} onClose={vi.fn()} onVoiceMissing={vi.fn()} />;
  const view = await mount(dialog("publicbook"));
  const run = [...view.container.querySelectorAll("button")].find(b => b.textContent === "speech.packRun")!;
  const audio = view.container.querySelector<HTMLInputElement>('input[name="publicAudio"]')!;
  http.mockClear();
  return { ...view, dialog, run, audio, flush, http, project, read, finish: () => act(async () => release()) };
}

it.each([false, true])("sends just audio=%s once after saving the current revision", async enabled => {
  const { container, run, audio, flush, http, finish } = await screen();
  expect(container.textContent).toContain("publicPack.contents");
  expect(audio.checked).toBe(false);
  if (enabled) await act(async () => audio.click());
  await act(async () => { run.click(); run.click(); });
  expect(flush).toHaveBeenCalledOnce();
  expect(http).not.toHaveBeenCalled();
  expect(audio.disabled).toBe(true);
  http.mockResolvedValueOnce(Response.json({ file: "book.speechproj", bytes: 256 }));
  await finish();
  expect(http).toHaveBeenCalledOnce();
  const [url, init] = http.mock.calls[0];
  expect(url).toMatch(/\/projects\/publicbook\/package$/);
  expect(init?.method).toBe("POST");
  expect(new Headers(init?.headers).get("x-project-rev")).toBe("7");
  expect(new Headers(init?.headers).get("x-speech-window")).toBe(WINDOW_ID);
  expect(JSON.parse(String(init?.body))).toEqual({ audio: enabled });
});

it("never opts an empty local book into sharing recordings", async () => {
  const { audio, run, http, finish } = await screen(true);
  expect(audio.checked).toBe(false);
  await act(async () => run.click());
  http.mockResolvedValueOnce(Response.json({ file: "empty.speechproj", bytes: 256 }));
  await finish();
  expect(http).toHaveBeenCalledOnce();
  expect(JSON.parse(String(http.mock.calls[0][1]?.body))).toEqual({ audio: false });
});

it("reports a failed flush without submitting and allows retry", async () => {
  const { run, flush, http, container } = await screen();
  flush.mockRejectedValueOnce(Error("save refused"));
  await act(async () => run.click());
  expect(http).not.toHaveBeenCalled();
  expect(container.textContent).toContain("save refused");
  expect(run.disabled).toBe(false);
});

it.each(["pid", "edit", "revision"])("stops a delayed save on a change of %s", async change => {
  const { run, http, finish, rerender, dialog, project, read } = await screen();
  await act(async () => run.click());
  if (change === "pid") await rerender(dialog("other"));
  if (change === "edit") await rerender(dialog("publicbook", { ...project, name: "edited" }));
  if (change === "revision") await read(8);
  await finish();
  expect(http.mock.calls.some(([url]) => String(url).endsWith("/package"))).toBe(false);
});
