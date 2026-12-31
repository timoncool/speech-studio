// @vitest-environment happy-dom
import { act, createRef, type ComponentProps } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, type QueueJob, type SetupStatus, type VoiceEntry } from "../src/lib/api";
import { matWav, refreshEngines } from "../src/lib/engines";
import { MAT3, MAT_CAM, speechApi, type EngineCaps, type SpeechProject } from "../src/lib/speech";
import MatTts from "../src/components/setup/MatTts";
import DownloadQueuePanel from "../src/components/setup/DownloadQueuePanel";
import EngineSelect from "../src/components/speech/EngineSelect";
import ProjectSettings from "../src/components/speech/ProjectSettings";
import i18n from "../src/lib/i18n";

vi.hoisted(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", vi.fn(async () => Response.json({})));
});

const digest = "a".repeat(64);
function release(unitId: string, downloadBytes: number) {
  return { unitId, releaseId: "v3", variant: unitId === MAT3 ? "int8" : "campplus", digest,
    kind: "model", family: unitId, label: { en: unitId }, backend: "cpu", version: "3",
    installedReleaseId: downloadBytes ? null : "v3", selectedReleaseId: downloadBytes ? null : "v3",
    runningReleaseId: null, previousReleaseId: null, held: false, busy: false, restartRequired: false,
    reason: null, downloadBytes, dependencies: [], actions: downloadBytes ? ["install"] : [] };
}
const mat = { id: MAT3, name: "Mat-TTS v3", languages: ["ru"], params: [], presets: [], clone: "timbre",
  streaming: true, max_chars: 200, seed_modes: ["random", "fixed"], reads: { stress: true }, unavailable: null } as unknown as EngineCaps;
const wav = { name: "Анна", audio: "wav", size: 160000, card: { duration_s: 5 } } as VoiceEntry;
let root: Root;
let host: HTMLDivElement;
let book: SpeechProject;
let saved: SpeechProject;
const request = vi.fn(async (url: RequestInfo | URL, init?: RequestInit) => {
  switch (new URL(String(url), "http://localhost").pathname) {
    case "/engines": return Response.json({ engines: [mat] });
    case "/voices": return Response.json({ voices: [wav], broken: [] });
    case "/setup/status": return Response.json({ packages: [release(MAT_CAM, 0)] });
    case "/setup/catalogue": return Response.json({ digest, status: "ok" });
    case "/setup/download": return Response.json({ download: { id: "job", attempt: 1 } });
    case "/projects/book":
      if (init?.method === "PUT") saved = JSON.parse(String(init.body));
      return Response.json(saved);
    case "/settings/ui-lang": return Response.json({});
    default: throw new Error(String(url));
  }
});
beforeEach(async () => {
  vi.stubGlobal("fetch", request);
  request.mockClear();
  await i18n.changeLanguage("ru");
  refreshEngines();
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  book = { settings: { engine: MAT3, lang: "ru", voice: null, params: { seed_mode: "fixed", seed: 27 },
    qc: { takes: 1, strictness: "normal" }, pause_same_ms: 100, pause_switch_ms: 200 },
    chapters: [{ blocks: [{ text: "Начало книги.", takes: [] }] }], cast: {} } as unknown as SpeechProject;
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

function selectFor(value: string) {
  return host.querySelector<HTMLOptionElement>('option[value="' + value + '"]')!.closest("select")!;
}
async function change(value: string) {
  const select = selectFor(value);
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
function open() {
  root.render(<ProjectSettings project={book} pid="book" onClose={vi.fn()} onChange={edit => {
    book = edit(structuredClone(book));
    open();
  }} />);
}

it("saves the book, restores seed and options, and requests a preview without adding a take", async () => {
  await act(async () => open());
  await change("female");
  await change("happy");
  await change("calm");
  await speechApi.put("book", book);
  await act(async () => root.render(null));
  book = await speechApi.get("book");
  await act(async () => open());
  expect(book.settings.params).toMatchObject({ seed: 27, seed_mode: "fixed",
    mat3: { gender: "female", emotion: "happy", style: "calm" } });
  for (const value of ["female", "happy", "calm"]) expect(selectFor(value).value).toBe(value);
  const preview = vi.spyOn(speechApi, "tryRule").mockResolvedValue({ job_id: "preview" });
  vi.spyOn(api, "watchJob").mockResolvedValue({ before: { file: "sample.flac" } });
  const play = [...host.querySelectorAll("button")].find(b => b.textContent === i18n.t("voice.preview"))!;
  await act(async () => play.click());
  expect(preview).toHaveBeenCalledWith("book", expect.objectContaining({ phrase: "Начало книги.", voice: null }));
  expect(host.querySelector("audio")?.src).toContain("/projects/book/tries/sample.flac");
  await change("male");
  expect(host.querySelector("audio")).toBeNull();
  expect(book.settings.params.mat3?.gender).toBe("male");
});

it("uses keyboard selection for a personal WAV and restores its reference mode", async () => {
  await act(async () => open());
  const picker = host.querySelector<HTMLInputElement>('[role="combobox"]')!;
  for (const key of ["ArrowDown", "Enter"]) {
    await act(async () => { picker.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true })); });
  }
  expect(book.settings.voice).toBe(wav.name);
  await change("speaker_only");
  await speechApi.put("book", book);
  await act(async () => root.render(null));
  book = await speechApi.get("book");
  await act(async () => open());
  expect(selectFor("speaker_only").value).toBe("speaker_only");
  expect(host.querySelector<HTMLInputElement>('[role="combobox"]')!.value).toContain(wav.name);
  for (const seconds of [2.99, 3, 10, 10.01]) {
    expect(matWav({ ...wav, card: { ...wav.card, duration_s: seconds } })).toBe(seconds >= 3 && seconds <= 10);
  }
  expect(matWav({ ...wav, audio: "mp3" })).toBe(false);
});

it("blocks English and unverified engines, including a reopened project on an old server", async () => {
  const render = (lang: string) => root.render(<EngineSelect value={null} onChange={vi.fn()} inherit="project"
    inheritEngine="higgs" projectEngine="higgs" voice={null} lang={lang} label="engine" />);
  await act(async () => render("en"));
  expect(selectFor(MAT3).options[1].disabled).toBe(true);
  await act(async () => render("ru"));
  expect(selectFor(MAT3).options[1].disabled).toBe(false);
  const engines = vi.spyOn(speechApi, "engines").mockResolvedValue({ engines: [{ ...mat, unavailable: "missing_release" }] });
  await act(async () => refreshEngines());
  expect(selectFor(MAT3).options[1].disabled).toBe(true);
  expect(host.textContent).toContain("missing_release");
  engines.mockResolvedValue({ engines: [] });
  await act(async () => { refreshEngines(); open(); });
  expect(selectFor(MAT3).selectedOptions[0].disabled).toBe(true);
  expect(host.querySelector('option[value="happy"]')).toBeNull();
});

it("shows one localized warning for an unverified server without package rows", async () => {
  const unavailable = "Mat-TTS requires a verified server";
  vi.spyOn(speechApi, "engines").mockResolvedValue({ engines: [{ ...mat, unavailable }] });
  const status = { packages: [], components: [] } as unknown as SetupStatus;
  const setup = { catalogue: null } as unknown as ComponentProps<typeof MatTts>["setup"];
  await act(async () => {
    refreshEngines();
    root.render(<MatTts status={status} setup={setup} disabled={false} queuePanel={createRef<HTMLDivElement>()} />);
  });
  expect(host.querySelectorAll(".text-warn")).toHaveLength(1);
  expect(host.querySelector('[role="status"]')?.textContent).toBe(i18n.t("mat3.blocked"));
});

it("installs directly and uses the real queue controls for cancellation and reinstallation", async () => {
  const queuePanel = createRef<HTMLDivElement>();
  let status = { packages: [release(MAT3, 123), release(MAT_CAM, 42)], components: [],
    queue: { revision: 1, items: [] } } as unknown as SetupStatus;
  const job: QueueJob = {
    id: "job", attempt: 1, ids: [MAT3], status: "queued", position: 1, phase: "waiting",
    downloaded: 0, total: 123, speedBps: 0, waitingS: 0, parts: [], startedAt: 1, updatedAt: 1,
  };
  const settlePackage = vi.fn(async () => {
    status = { ...status, queue: { ...status.queue!, items: [job] } };
    render();
    return false;
  });
  const setup = { catalogue: { digest, status: "ok" }, settlePackage } as unknown as ComponentProps<typeof MatTts>["setup"];
  const render = () => root.render(<>
    <div ref={queuePanel}><DownloadQueuePanel status={status} refresh={async () => status} onResume={vi.fn()} /></div>
    <MatTts status={status} setup={setup} disabled={false} queuePanel={queuePanel} />
  </>);
  const consent = vi.spyOn(api, "setSelection");
  await act(async () => render());
  expect(host.querySelector(`[data-settings-part="${MAT3}"]`)?.textContent).toContain("CAM++");
  expect(host.textContent).toContain("123");
  expect(host.textContent).toContain("42");
  expect(host.textContent).not.toContain("OpenRAIL");
  expect(host.textContent).toContain("CAM++");
  expect(host.querySelector("input[type=checkbox]")).toBeNull();
  expect(host.querySelector("button")!.disabled).toBe(false);
  await act(async () => host.querySelector("button")!.click());
  expect(settlePackage).toHaveBeenCalledTimes(1);
  expect(consent).not.toHaveBeenCalled();
  const section = queuePanel.current!.querySelector("section")!;
  const cancelButton = section.querySelector("button")!;
  expect(section.getAttribute("aria-label")).toBe(i18n.t("queue84.title"));
  expect(cancelButton.getAttribute("aria-label")).toContain(i18n.t("queue84.remove"));
  expect(document.activeElement).toBe(section);
  expect(JSON.parse(String(request.mock.calls.find(([url]) => String(url).endsWith("/setup/download"))?.[1]?.body)).package)
    .toMatchObject({ unitId: MAT3, action: "install", offline: false });
  const cancel = vi.spyOn(api, "setupQueueAction").mockResolvedValue({} as never);
  await act(async () => cancelButton.click());
  expect(cancel).toHaveBeenCalledWith(job, "cancel");
  status.queue!.items.length = 0;
  await act(async () => render());
  await act(async () => host.querySelector("button")!.click());
  expect(settlePackage).toHaveBeenCalledTimes(2);
});

it("selects installed releases and blocks unavailable package actions", async () => {
  const queuePanel = createRef<HTMLDivElement>();
  const row = { ...release(MAT3, 0), selectedReleaseId: null, actions: ["select"] };
  const cam = release(MAT_CAM, 42);
  const status = { packages: [row, cam], components: [], queue: { revision: 1, items: [] } } as unknown as SetupStatus;
  const settlePackage = vi.fn().mockResolvedValue(true);
  const setup = { catalogue: { digest, status: "ok" }, settlePackage } as unknown as ComponentProps<typeof MatTts>["setup"];
  const render = () => root.render(<MatTts status={status} setup={setup} disabled={false} queuePanel={queuePanel} />);
  await act(async () => render());
  await act(async () => host.querySelector("button")!.click());
  expect(JSON.parse(String(request.mock.calls.find(([url]) => String(url).endsWith("/setup/download"))?.[1]?.body)).package)
    .toMatchObject({ unitId: MAT3, action: "select", offline: true });
  for (const field of ["held", "busy"] as const) {
    row[field] = true;
    await act(async () => render());
    expect(host.querySelector("button")!.disabled).toBe(true);
    row[field] = false;
  }
  status.queue = undefined;
  await act(async () => render());
  expect(host.querySelectorAll("button")[0].disabled).toBe(false);
  expect(host.querySelectorAll("button")[1].disabled).toBe(true);
  setup.catalogue = null;
  await act(async () => render());
  expect(host.querySelectorAll("button")).toHaveLength(0);
});
