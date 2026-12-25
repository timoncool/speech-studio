import { act, createElement, type ComponentType } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { appVersion } from "../src/lib/appVersion";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
const apiFetch = vi.hoisted(() => vi.fn());
vi.mock("../src/lib/api", () => ({ apiFetch, BASE: "" }));

type DialogModule = { default: ComponentType<{ open: boolean; onClose: () => void }> };
const { default: Dialog } = await vi.importActual<DialogModule>("../src/components/settings/ProblemReportDialog.tsx");

const build = "0.6.0";
const preview = "0.7.0-preview.4+LOCAL";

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
  vi.stubGlobal("__SPEECH_STUDIO_VERSION__", "0.7.0");
  expect(appVersion()).toBe("0.7.0");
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

it("shows the shell version and passes it intact to GitHub without submitting", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("__SPEECH_STUDIO_VERSION__", preview);
  const container = document.createElement("div");
  const root = createRoot(container);
  try {
    await act(async () => { root.render(createElement(Dialog, { open: true, onClose: vi.fn() })); });
    expect(container.querySelector("h2 + span")?.textContent).toBe("v" + preview);
    const link = new URL(container.querySelector("a")!.href);
    expect(link.hostname).toBe("github.com");
    expect(link.searchParams.get("version")).toBe(preview);
    expect(apiFetch).not.toHaveBeenCalled();
  } finally {
    await act(async () => { root.unmount(); });
  }
});
