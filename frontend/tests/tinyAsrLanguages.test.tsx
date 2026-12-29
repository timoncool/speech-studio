// @vitest-environment happy-dom
import { act, type ComponentProps } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import TinyAsrLanguages from "../src/components/setup/TinyAsrLanguages";
import type { Release } from "../src/lib/componentUpdates";
import type { SetupStatus } from "../src/lib/api";

vi.mock("react-i18next", async importOriginal => ({
  ...await importOriginal<typeof import("react-i18next")>(),
  useTranslation: () => ({ i18n: { language: "en" }, t: (key: string) => key }),
}));

const digest = "a".repeat(64);
function pack(id: string): Release {
  return {
    unitId: "tinyasr-" + id, releaseId: "v1", variant: "cpu", kind: "model",
    family: "audio", version: "10", backend: "cpu", label: { en: "opaque" }, digest,
    installedReleaseId: null, selectedReleaseId: null, runningReleaseId: null, previousReleaseId: null,
    held: false, busy: false, restartRequired: false, reason: null, downloadBytes: 33400935,
    dependencies: ["tinyasr-engine", "tinyasr-silero"].map(unitId => ({ unitId, releaseId: "v1", variant: "cpu" })),
    actions: ["install"],
  };
}

let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
const request = vi.fn();
const settlePackage = vi.fn();
beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", request);
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

function show(packages: Release[], check_status = "current") {
  const status = { components: [], packages } as unknown as SetupStatus;
  const setup = {
    catalogue: { revision: 1, check_status, digest, status: "ok" }, settlePackage,
  } as unknown as ComponentProps<typeof TinyAsrLanguages>["setup"];
  act(() => root.render(<TinyAsrLanguages setup={setup} status={status} selection="explicit-fr"
    disabled={false} loadCap={vi.fn()} />));
}

function choose(value: string, selector = "select") {
  const input = host.querySelector<HTMLInputElement | HTMLSelectElement>(selector)!;
  act(() => {
    if (input instanceof HTMLSelectElement) input.value = value;
    else Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event(selector === "select" ? "change" : "input", { bubbles: true }));
  });
}

it("lists each language once, keeps all variants and never activates a language by filtering", () => {
  const ru = pack("en-ru-uk");
  show([pack("fr-de"), pack("zh"), pack("en-es-it-pt"), ru, { ...ru, variant: "alternate" }]);
  const codes = Array.from(host.querySelectorAll("option"), o => o.value);
  expect(codes.slice(1, 3)).toEqual(["ru", "en"]);
  expect(codes.filter(code => code === "en")).toHaveLength(1);
  for (const [code, count] of [["ru", 2], ["en", 3], ["fr", 1], ["es", 1], ["zh", 1], ["pt", 1]] as const) {
    choose(code);
    expect(host.querySelectorAll('button[aria-label^="up08.install:"]')).toHaveLength(count);
  }
  choose("French", "input[type=search]");
  expect(host.querySelector("article")?.textContent).toContain("tinyasr-fr-de");
  expect(host.querySelectorAll("article")).toHaveLength(1);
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
    unitId: "tinyasr-en-ru-uk", releaseId: "v1", variant: "cpu", action: "install", digest, offline: false,
  } });
  expect(settlePackage).toHaveBeenCalledWith(expect.anything(), { id: "job", attempt: 2 });
});

it("keeps verified offline installations visible but rejects missing dependencies and digest drift", () => {
  const installed: Release = { ...pack("fr-de"), installedReleaseId: "v1", actions: ["hold"], downloadBytes: 0 };
  show([installed], "offline");
  expect(host.querySelector("article")?.textContent).toContain("up08.installed");
  expect(host.querySelector('button[aria-label^="up08.install:"]')).toBeNull();
  for (const rows of [[], [{ ...installed, dependencies: [] }], [{ ...installed, digest: "b".repeat(64) }]]) {
    show(rows);
    expect(host.querySelector("article")).toBeNull();
    expect(host.textContent).toContain("tinyAsrLanguages.unavailable");
  }
  expect(request).not.toHaveBeenCalled();
});
