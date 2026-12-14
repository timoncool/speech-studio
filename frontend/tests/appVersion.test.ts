import { afterEach, expect, it, vi } from "vitest";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
});

it("prefers the desktop version over an older web bundle", async () => {
  vi.stubGlobal("window", { __SPEECH_STUDIO_VERSION__: "9.8.7-preview.2" });
  expect((await import("../src/lib/appVersion")).appVersion).toBe("9.8.7-preview.2");
});

it("uses the build version in a standalone browser", async () => {
  vi.stubGlobal("__APP_VERSION__", "1.2.3");
  vi.stubGlobal("window", {});
  expect((await import("../src/lib/appVersion")).appVersion).toBe("1.2.3");
});
