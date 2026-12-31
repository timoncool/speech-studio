// @vitest-environment happy-dom
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, createElement, type ComponentType } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { appVersion } from "../src/lib/appVersion";
import { issueReportUrl } from "../src/lib/links";

vi.hoisted(() => {
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    if (url !== "/settings/ui-lang" || init.method !== "PUT") throw new Error(`Unexpected fetch: ${url}`);
    return new Response(null, { status: 204 });
  });
});
vi.mock("react-i18next", async importOriginal => ({
  ...await importOriginal<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
const apiFetch = vi.hoisted(() => vi.fn());
vi.mock("../src/lib/api", () => ({ apiFetch, BASE: "" }));

type DialogModule = { default: ComponentType<{ open: boolean; onClose: () => void }> };
const { default: Dialog } = await vi.importActual<DialogModule>("../src/components/settings/ProblemReportDialog.tsx");

const read = (path: string) => readFileSync(join(import.meta.dirname, "../..", path), "utf8").replaceAll("\r\n", "\n");
const build: string = JSON.parse(read("desktop/src-tauri/tauri.conf.json")).version;
const preview = "0.7.0-preview.4+LOCAL";

it("keeps the installer, desktop, server and frontend at the same version", () => {
  expect(build).toMatch(/^\d+\.\d+\.\d+(?:[-+].+)?$/);
  expect(read("desktop/src-tauri/Cargo.toml")).toContain(`name = "speech-studio-desktop"\nversion = "${build}"`);
  expect(read("Cargo.toml")).toContain(`[workspace.package]\nversion = "${build}"`);
  expect(JSON.parse(read("frontend/package.json")).version).toBe(build);
  const npm = JSON.parse(read("frontend/package-lock.json"));
  expect(npm.version).toBe(build);
  expect(npm.packages[""].version).toBe(build);
  for (const path of ["Cargo.lock", "desktop/src-tauri/Cargo.lock"]) {
    expect(read(path)).toContain(`name = "speech-server"\nversion = "${build}"`);
  }
  expect(read("desktop/src-tauri/Cargo.lock")).toContain(`name = "speech-studio-desktop"\nversion = "${build}"`);
});

beforeEach(() => {
  vi.stubGlobal("__APP_VERSION__", build);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

it("uses the build version on the web without a shell", () => {
  expect(appVersion()).toBe(build);
});

it("reads the current shell version before rendering", () => {
  vi.stubGlobal("__SPEECH_STUDIO_VERSION__", "0.7.1");
  expect(appVersion()).toBe("0.7.1");
  vi.stubGlobal("__SPEECH_STUDIO_VERSION__", preview);
  expect(appVersion()).toBe(preview);
});

it.each(["", "   ", "not-a-version", "v1.2.3", 42, null, { version: preview }])("rejects invalid shell value %j", value => {
  vi.stubGlobal("__SPEECH_STUDIO_VERSION__", value);
  expect(appVersion()).toBe(build);
});

it("ignores URL and storage overrides in the web app and widget", () => {
  const original = location.href;
  try {
    history.replaceState(null, "", "?widget&version=9.9.9&__SPEECH_STUDIO_VERSION__=9.9.9");
    localStorage.setItem("version", "8.8.8");
    localStorage.setItem("__SPEECH_STUDIO_VERSION__", "8.8.8");
    expect(appVersion()).toBe(build);
    vi.stubGlobal("__SPEECH_STUDIO_VERSION__", preview);
    expect(appVersion()).toBe(preview);
  } finally {
    history.replaceState(null, "", original);
    localStorage.removeItem("version");
    localStorage.removeItem("__SPEECH_STUDIO_VERSION__");
  }
});

it("preserves the exact preview version in an explicitly generated issue URL", () => {
  expect(new URL(issueReportUrl(preview)).searchParams.get("version")).toBe(preview);
});

it.each([preview, "0.7.0"])("shows and prefills only releases for %s and respects opting out without submitting", async version => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("__SPEECH_STUDIO_VERSION__", version);
  const container = document.createElement("div");
  const root = createRoot(container);
  try {
    await act(async () => { root.render(createElement(Dialog, { open: true, onClose: vi.fn() })); });
    const dialog = container.querySelector('form[role="dialog"]')!;
    if (version === preview) expect(dialog.textContent).not.toContain(version);
    else expect(dialog.textContent).toContain("v" + version);
    const link = new URL(container.querySelector("a")!.href);
    expect(link.hostname).toBe("github.com");
    expect(link.searchParams.get("version")).toBe(version === preview ? null : version);
    const prefill = [...container.querySelectorAll("label")]
      .find(label => label.textContent?.includes("report.githubPrefill"))!.querySelector("input")!;
    expect(prefill.checked).toBe(true);
    await act(async () => prefill.click());
    expect(prefill.checked).toBe(false);
    expect(new URL(container.querySelector("a")!.href).searchParams.has("version")).toBe(false);
    await act(async () => prefill.click());
    expect(prefill.checked).toBe(true);
    const optedIn = new URL(container.querySelector("a")!.href);
    expect(optedIn.hostname).toBe("github.com");
    if (version === preview) expect(optedIn.searchParams.has("version")).toBe(false);
    else expect(optedIn.searchParams.get("version")).toBe(version);
    expect(apiFetch).not.toHaveBeenCalled();
  } finally {
    await act(async () => { root.unmount(); });
  }
});
