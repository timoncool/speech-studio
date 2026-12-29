import { beforeAll, expect, vi } from "vitest";

// Only these suites import the real i18n bootstrap indirectly. Capture the
// one startup notification, then restore fetch before any test runs.
const startup = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
  if (url !== "/settings/ui-lang" || init?.method !== "PUT") {
    throw new Error("Unexpected request while loading translations");
  }
  return new Response(null, { status: 204 });
});

beforeAll(() => {
  try {
    // Inspect the complete history even if an importer catches a rejected request.
    expect(startup.mock.calls).toEqual([["/settings/ui-lang", {
      method: "PUT",
      headers: { "Content-Type": "application/json", "x-hub-skip": "1" },
      body: JSON.stringify({ lang: document.documentElement.lang.split("-")[0] }),
    }]]);
  } finally {
    startup.mockRestore();
  }
});
