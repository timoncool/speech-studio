// @vitest-environment happy-dom
import { act, type ComponentProps } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import TinyAsrLanguages from "../src/components/setup/TinyAsrLanguages";
import type { Release } from "../src/lib/componentUpdates";
import { api, type EngineRoute, type SetupStatus } from "../src/lib/api";
import { asrLanguageChoices } from "../src/lib/asrLanguageChoices";
import type { ModelRoute } from "../src/lib/modelRoutes";

vi.hoisted(() => vi.stubGlobal("fetch", async () => new Response()));
vi.mock("react-i18next", async importOriginal => ({
  ...await importOriginal<typeof import("react-i18next")>(),
  useTranslation: () => ({ i18n: { language: "en" }, t: (key: string) => key }),
}));

const digest = "a".repeat(64);
function pack(id: string): Release {
  return {
    unitId: "tinyasr-" + id, releaseId: "v1", variant: "q4_0", kind: "model",
    family: "audio", version: "10", backend: "any", label: { en: "opaque" }, digest,
    installedReleaseId: null, selectedReleaseId: null, runningReleaseId: null, previousReleaseId: null,
    held: false, busy: false, restartRequired: false, reason: null, downloadBytes: 33400935,
    dependencies: [],
    actions: ["install"],
  };
}

let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
const request = vi.fn();
const settlePackage = vi.fn();
const loadCap = vi.fn();
beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", request);
  request.mockResolvedValue(Response.json({ tinyasr_pack: "auto" }));
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

function show(packages: Release[], check_status = "current", preferredPack = "auto", initialLanguage = "", dictationLanguage = "auto") {
  const status = { components: [], packages } as unknown as SetupStatus;
  const setup = {
    catalogue: { revision: 1, check_status, digest, status: "ok" }, settlePackage,
  } as unknown as ComponentProps<typeof TinyAsrLanguages>["setup"];
  act(() => root.render(<TinyAsrLanguages setup={setup} status={status} selection="explicit-fr" preferredPack={preferredPack} initialLanguage={initialLanguage}
    dictationLanguage={dictationLanguage} disabled={false} loadCap={loadCap} />));
}

it("saves dictation languages independently of the catalog filter and restores the server preference", async () => {
  const row = pack("en-ru-uk");
  const installed = { ...row, installedReleaseId: row.releaseId, selectedReleaseId: row.releaseId };
  const setSelection = vi.spyOn(api, "setSelection").mockResolvedValue({ tinyasr_pack: "auto" });
  show([installed], "current", row.unitId);
  const select = host.querySelector<HTMLSelectElement>('select[aria-label="tinyAsrLanguages.dictationLanguage"]')!;
  expect(Array.from(select.options, option => option.value)).toEqual(["auto", "ru", "en", "uk"]);
  choose("ru");
  expect(setSelection).not.toHaveBeenCalled();
  await act(async () => {
    select.value = "en";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(setSelection).toHaveBeenCalledExactlyOnceWith("tinyasr_dictation_lang", "en");
  expect(loadCap).toHaveBeenCalledOnce();
  show([installed], "current", row.unitId, "", "en");
  expect(select.value).toBe("en");
  await act(async () => {
    select.value = "auto";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(setSelection).toHaveBeenLastCalledWith("tinyasr_dictation_lang", "auto");
  expect(request).not.toHaveBeenCalled();
});

it("retains an unavailable language and exposes pending and failed saves", async () => {
  const row = pack("fr-de");
  const installed = { ...row, installedReleaseId: row.releaseId, selectedReleaseId: row.releaseId };
  let rejectSave!: (error: Error) => void;
  const setSelection = vi.spyOn(api, "setSelection").mockReturnValue(new Promise((_, reject) => { rejectSave = reject; }));
  show([installed], "current", row.unitId, "", "en");
  const select = host.querySelector<HTMLSelectElement>('select[aria-label="tinyAsrLanguages.dictationLanguage"]')!;
  expect(select.value).toBe("en");
  expect(select.selectedOptions[0].disabled).toBe(true);
  expect(Array.from(select.options, option => option.value)).toEqual(["auto", "en", "fr", "de"]);
  act(() => { select.value = "fr"; select.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(select.disabled).toBe(true);
  await act(async () => { rejectSave(new Error("save failed")); });
  expect(select.disabled).toBe(false);
  expect(select.value).toBe("en");
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("save failed");
  expect(setSelection).toHaveBeenCalledExactlyOnceWith("tinyasr_dictation_lang", "fr");
  expect(loadCap).not.toHaveBeenCalled();
});

function choose(value: string, selector = "select") {
  const input = host.querySelector<HTMLInputElement | HTMLSelectElement>(selector === "select"
    ? 'select[aria-label="tinyAsrLanguages.title"]' : selector)!;
  act(() => {
    if (input instanceof HTMLSelectElement) input.value = value;
    else Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event(selector === "select" ? "change" : "input", { bubbles: true }));
  });
}

it("lists each language once, keeps all variants and never activates a language by filtering", () => {
  const ru = pack("en-ru-uk");
  show([pack("fr-de"), pack("zh"), pack("en-es-it-pt"), ru, { ...ru, variant: "alternate" }]);
  expect(Array.from(host.querySelector<HTMLSelectElement>('select[aria-label="tinyAsrLanguages.preference"]')!.options,
    option => option.value)).toEqual(["auto"]);
  const languageSelect = host.querySelector<HTMLSelectElement>('select[aria-label="tinyAsrLanguages.title"]')!;
  const codes = Array.from(languageSelect.options, option => option.value);
  expect(codes.slice(1, 3)).toEqual(["ru", "en"]);
  expect(codes.filter(code => code === "en")).toHaveLength(1);
  for (const [code, count] of [["ru", 1], ["en", 2], ["fr", 1], ["es", 1], ["zh", 1], ["pt", 1]] as const) {
    choose(code);
    expect(host.querySelectorAll('button[aria-label^="up08.install:"]')).toHaveLength(count);
  }
  choose("French", "input[type=search]");
  expect(host.querySelector("article")?.textContent).toContain("tinyasr-fr-de");
  expect(host.querySelectorAll("article")).toHaveLength(1);
  expect(request).not.toHaveBeenCalled();
});

it("opens the requested language from dictation and offers every compatible receipt", () => {
  show([pack("en-ru-uk"), pack("uz"), pack("fr-de")], "current", "auto", "en");
  const list = host.querySelector<HTMLSelectElement>('select[aria-label="tinyAsrLanguages.title"]')!;
  expect(list.value).toBe("en");
  expect(host.querySelectorAll("article")).toHaveLength(2);
  expect(host.textContent).toContain("tinyasr-uz");
  expect(host.textContent).not.toContain("tinyasr-fr-de");
  expect(request).not.toHaveBeenCalled();
});

it("invalidates an update confirmation when the user changes language", () => {
  show([{ ...pack("zh"), actions: ["update"] }, pack("fr-de")]);
  choose("zh");
  act(() => host.querySelector<HTMLButtonElement>('button[aria-label^="up08.update:"]')!.click());
  expect(host.querySelector("[role=alertdialog]")).toBeTruthy();
  choose("fr");
  expect(host.querySelector("[role=alertdialog]")).toBeNull();
  expect(request).not.toHaveBeenCalled();
});

it("submits one confirmed package through the manager, surfaces interruption and retries", async () => {
  show([pack("en-ru-uk"), pack("en-es-it-pt")]);
  choose("ru");
  async function confirm() {
    act(() => host.querySelector<HTMLButtonElement>('button[aria-label^="up08.install:"]')!.click());
    await act(async () => { host.querySelectorAll<HTMLButtonElement>('[role=alertdialog] button')[1].click(); });
  }
  request.mockRejectedValueOnce(new Error("interrupted"));
  await confirm();
  expect(host.querySelector("[role=alert]")).toBeTruthy();
  request.mockResolvedValueOnce(Response.json({ download: { id: "job", attempt: 2 } }));
  await confirm();
  expect(String(request.mock.calls[1][0])).toMatch(/\/setup\/download$/);
  expect(JSON.parse(request.mock.calls[1][1].body)).toEqual({ package: {
    unitId: "tinyasr-en-ru-uk", releaseId: "v1", variant: "q4_0", action: "install", digest, offline: false,
  } });
  expect(settlePackage).toHaveBeenCalledWith(expect.anything(), { id: "job", attempt: 2 });
});

it("keeps verified offline installations visible but rejects missing dependencies and digest drift", () => {
  const installed: Release = { ...pack("fr-de"), installedReleaseId: "v1", actions: ["hold"], downloadBytes: 0 };
  show([installed], "offline");
  expect(host.querySelector("article")?.textContent).toContain("up08.installed");
  expect(host.querySelector('button[aria-label^="up08.install:"]')).toBeNull();
  for (const rows of [[], [{ ...installed, dependencies: [{ unitId: "old", releaseId: "v1", variant: "cpu" }] }], [{ ...installed, digest: "b".repeat(64) }]]) {
    show(rows);
    expect(host.querySelector("article")).toBeNull();
    expect(host.textContent).toContain("tinyAsrLanguages.unavailable");
  }
  expect(request).not.toHaveBeenCalled();
});

it("offers only signed, installed, active TinyASR packs as preferences and saves the exact package id", async () => {
  const active = (row: Release): Release => ({ ...row, installedReleaseId: row.releaseId, selectedReleaseId: row.releaseId,
    actions: ["hold"], downloadBytes: 0 });
  const enRu = active(pack("en-ru-uk"));
  const enEs = active(pack("en-es-it-pt"));
  const rows = [{ ...enRu, busy: true }, enEs, pack("zh"), { ...pack("fr-de"), damaged: true, selectedReleaseId: "v1" }];
  show(rows, "current", "auto");
  const setSelection = vi.spyOn(api, "setSelection").mockResolvedValue({ tinyasr_pack: "auto" });
  const preference = host.querySelector<HTMLSelectElement>('select[aria-label="tinyAsrLanguages.preference"]')!;
  expect(Array.from(preference.options, option => option.value)).toEqual(["auto", enRu.unitId, enEs.unitId]);
  await act(async () => {
    preference.value = enEs.unitId;
    preference.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(setSelection).toHaveBeenCalledExactlyOnceWith("tinyasr_pack", enEs.unitId);
  expect(loadCap).toHaveBeenCalledOnce();
});

it("keeps a selected English preference while Russian remains available and never starts a download", () => {
  const active = (row: Release): Release => ({ ...row, installedReleaseId: row.releaseId, selectedReleaseId: row.releaseId,
    actions: ["hold"], downloadBytes: 0 });
  const rows = [active(pack("en-ru-uk")), active(pack("en-es-it-pt"))];
  show(rows, "current", "tinyasr-en-es-it-pt");
  const preference = host.querySelector<HTMLSelectElement>('select[aria-label="tinyAsrLanguages.preference"]')!;
  choose("ru");
  expect(preference.value).toBe("tinyasr-en-es-it-pt");
  expect(Array.from(preference.options, option => option.value)).toContain("tinyasr-en-ru-uk");
  expect(host.querySelectorAll('button[aria-label^="up08.install:"]')).toHaveLength(0);
  expect(request).not.toHaveBeenCalled();
});

it("shows exact package languages and keeps unusual language tags renderable", () => {
  show([pack("zh"), pack("uz"), pack("ar")]);
  choose("uz-Latin-Russian");
  expect(host.querySelectorAll("article")).toHaveLength(1);
  expect(host.textContent).toContain("uz-Latin-Russian");
  choose("ar-Levantine");
  expect(host.querySelectorAll("article")).toHaveLength(1);
  expect(host.textContent).toContain("ar-Levantine");
  choose("zh-Hant");
  expect(host.querySelectorAll("article")).toHaveLength(1);
  expect(host.textContent).toContain("zh-Hant");
});

it("rejects invalid variants and preferences for damaged or outdated releases", () => {
  const row = pack("zh");
  show([{ ...row, variant: "cpu" }, { ...pack("fr-de"), dependencies: [{ unitId: "old", releaseId: "v1", variant: "cpu" }] },
    { ...pack("uz"), installedReleaseId: null, selectedReleaseId: "v1", damaged: true },
    { ...pack("ar"), installedReleaseId: "old", selectedReleaseId: "old" }], "current", "tinyasr-ar");
  expect(host.querySelectorAll("article")).toHaveLength(2);
  expect(host.textContent).not.toContain("tinyasr-fr-de");
  expect(host.textContent).not.toContain("tinyasr-zh");
  const preference = host.querySelector<HTMLSelectElement>('select[aria-label="tinyAsrLanguages.preference"]')!;
  expect(preference.value).toBe("tinyasr-ar");
  expect(preference.selectedOptions[0].disabled).toBe(true);
});

it("uses the selected TinyASR pack's exact languages without changing ordinary routes", () => {
  const route = { task: "asr", route_id: "route", model: "tinyasr-zh", profile_slug: "tinyasr" };
  expect(asrLanguageChoices([route], "route")).toEqual(["zh", "zh-Hans", "zh-Hant"]);
  expect(asrLanguageChoices([{ ...route, model: "tinyasr-uz", languages: ["uz-latin-russian", "en", "ja", "auto"] }], "route"))
    .toEqual(["uz-Latin-Russian", "en"]);
  expect(asrLanguageChoices([{ ...route, model: "tinyasr-ar" }], "route")).toContain("ar-Levantine");
  expect(asrLanguageChoices([{ ...route, model: "" }], "route")).toEqual(["en", "ru", "uk"]);
  expect(asrLanguageChoices([{ ...route, model: "tinyasr-unknown" }], "route")).toEqual([]);
  expect(asrLanguageChoices([{ ...route, packages: [{ unitId: "tinyasr-uz", selected: true } as never] }], "route"))
    .toContain("uz-Latin-Russian");
  expect(asrLanguageChoices([{ ...route, model: "other", profile_slug: "other", languages: ["JA", "auto"] }], "route"))
    .toEqual(["ja", "auto"]);
});

it("accepts both route contracts and handles incomplete package identities", () => {
  const engine: EngineRoute = { task: "asr", route_id: "route", model: "ordinary", family: "other", mode: "offline",
    selectable: true, packages: [{ installed: true, selected: true }] };
  expect(asrLanguageChoices([engine], "route")).toContain("auto");
  expect(asrLanguageChoices([{ ...engine, model: "tinyasr-zh", family: "tinyasr" }], "route"))
    .toEqual(["zh", "zh-Hans", "zh-Hant"]);
  const model: ModelRoute = { ...engine, profile_stage: undefined, engine: "tinyasr", model: "tinyasr-zh", family: "tinyasr",
    requested_backend: null, planned_backend: null, backend: null, requested_device: null, actual_device: null,
    running: false, release_id: null, generation: null, identity_reason: null, selection_reason: null, reason: null,
    profile_params: { session: {}, request: {} }, packages: [{ unitId: "tinyasr-uz", selected: true,
      release_id: "v1", variant: "q4_0", generation: "g", installed: true, busy: false, downloadBytes: 0,
      files: [], package: null }] };
  expect(asrLanguageChoices([model], "route")).toContain("uz-Latin-Russian");
  for (const unitId of [undefined, null, 42, ""]) {
    expect(asrLanguageChoices([{ ...model, packages: [{ ...model.packages[0], unitId }] }], "route"))
      .toEqual(["zh", "zh-Hans", "zh-Hant"]);
  }
  for (const name of ["constructor", "__proto__", "tinyasr-unknown"]) {
    expect(asrLanguageChoices([{ ...model, model: name, packages: [] }], "route")).toEqual([]);
  }
});
